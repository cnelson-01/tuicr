//! A trigram index for find in files, so that only the first search of a
//! repository reads every file.
//!
//! The index lives outside the repository, one file per checkout under the
//! user's cache directory (`<cache>/find-index/<repo id>/index`). It lists
//! the files a search covers (the set `rg` would search: `.gitignore`,
//! `.ignore`, `.rgignore`, hidden files left out) with the modification
//! time and size each had, and for every three-byte sequence found in them
//! (ASCII letters lowered) the files that hold it.
//!
//! A search ([`search`]) never trusts the index for what a file holds now:
//!
//! 1. the tree is walked and every file's time and size compared with the
//!    index (a stat per file, no reads);
//! 2. the index names the unchanged files that can hold the query, from
//!    the query's trigrams;
//! 3. those, and every file that is new or changed, are read and matched
//!    here, with the `regex` crate that `rg` is built on.
//!
//! So the hits are those of a full search of the tree as it is, and what a
//! stale index costs is only time. When many files have changed the index
//! is built again in the background ([`ensure_build`]); the first search of
//! a repository, with no index yet, starts that build and goes to `rg` or
//! `git grep` as before.
//!
//! Differences from `rg` that remain: a UTF-16 file is taken for binary and
//! skipped, a file whose path is not UTF-8 is not searched, and an ASCII
//! letter matches only its ASCII other case (not `K`, the Kelvin sign).

use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::fs::File;
use std::io::{self, BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use super::find::FindHit;

/// Environment variable that replaces the directory the indexes are kept
/// in (`<cache>/find-index`).
pub const INDEX_DIR_ENV: &str = "TUICR_FIND_INDEX_DIR";

const MAGIC: &[u8; 8] = b"TUICRFI\x01";
const VERSION: u32 = 1;
const HEADER_LEN: u64 = 72;
const TABLE_ENTRY_LEN: usize = 32;
const DICT_ENTRY_LEN: usize = 16;

/// Files larger than this are not indexed; every search reads them.
const MAX_INDEXED_FILE: u64 = 16 << 20;
/// A NUL byte this near the start makes a file binary, as for git.
const BINARY_SNIFF: usize = 8192;
/// Sorted runs the build merges; also bounds the files it holds open.
const MAX_RUNS: usize = 128;
const MIN_CHUNK_FILES: usize = 64;
const MAX_THREADS: usize = 8;
/// Posting lists intersected for one query, rarest first.
const MAX_LISTS: usize = 8;
/// A file modified this close to the build may change again within the
/// same timestamp, so its entry is never trusted.
const RACY_WINDOW: Duration = Duration::from_secs(2);
/// Temporary build directories older than this were left by a build that
/// did not finish.
const STALE_BUILD: Duration = Duration::from_secs(600);

/// The file was not indexed (too large, unreadable): always read.
const FLAG_ALWAYS: u32 = 1;
/// The file is binary: never searched while its time and size stand.
const FLAG_BINARY: u32 = 2;
/// Modified too close to the build to trust the entry: always read.
const FLAG_RACY: u32 = 4;

/// The directory the indexes are kept in: `TUICR_FIND_INDEX_DIR` when set,
/// else `<cache>/find-index`. `None` when the platform offers no cache
/// directory.
pub fn default_base_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os(INDEX_DIR_ENV).filter(|dir| !dir.is_empty()) {
        let dir = PathBuf::from(dir);
        return Some(std::path::absolute(&dir).unwrap_or(dir));
    }
    directories::ProjectDirs::from("", "", "tuicr").map(|dirs| dirs.cache_dir().join("find-index"))
}

/// The index file of the checkout at `root`.
pub(crate) fn index_file(base: &Path, root: &Path) -> PathBuf {
    base.join(crate::lsp::state::repo_id(root)).join("index")
}

/// A file's modification time and size: what tells a changed file from an
/// unchanged one without reading it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct Stamp {
    secs: i64,
    nanos: u32,
    size: u64,
}

impl Stamp {
    fn of(meta: &std::fs::Metadata) -> Self {
        let (secs, nanos) = match meta.modified().ok().map(|t| t.duration_since(UNIX_EPOCH)) {
            Some(Ok(since)) => (since.as_secs() as i64, since.subsec_nanos()),
            Some(Err(before)) => (-(before.duration().as_secs() as i64), 0),
            None => (0, 0),
        };
        Self {
            secs,
            nanos,
            size: meta.len(),
        }
    }

    fn modified(&self) -> SystemTime {
        if self.secs >= 0 {
            UNIX_EPOCH + Duration::new(self.secs as u64, self.nanos)
        } else {
            UNIX_EPOCH
        }
    }
}

/// A file of the tree as it is now.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Walked {
    /// Path under the root, `/`-separated as the tools print it.
    rel: String,
    stamp: Stamp,
}

fn threads() -> usize {
    std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .min(MAX_THREADS)
}

/// The files a search of `root` covers, sorted by path: what `rg` searches
/// by default. Symbolic links are not followed and not listed.
fn walk(root: &Path) -> Vec<Walked> {
    let (tx, rx) = channel();
    ignore::WalkBuilder::new(root)
        .add_custom_ignore_filename(".rgignore")
        .threads(threads())
        .build_parallel()
        .run(|| {
            let tx = tx.clone();
            Box::new(move |entry| {
                let Ok(entry) = entry else {
                    return ignore::WalkState::Continue;
                };
                if !entry.file_type().is_some_and(|kind| kind.is_file()) {
                    return ignore::WalkState::Continue;
                }
                let Ok(meta) = entry.metadata() else {
                    return ignore::WalkState::Continue;
                };
                let rel = entry.path().strip_prefix(root).ok().and_then(Path::to_str);
                if let Some(rel) = rel {
                    let rel = if std::path::MAIN_SEPARATOR == '/' {
                        rel.to_string()
                    } else {
                        rel.replace(std::path::MAIN_SEPARATOR, "/")
                    };
                    let _ = tx.send(Walked {
                        rel,
                        stamp: Stamp::of(&meta),
                    });
                }
                ignore::WalkState::Continue
            })
        });
    drop(tx);
    let mut files: Vec<Walked> = rx.into_iter().collect();
    files.sort_by(|a, b| a.rel.cmp(&b.rel));
    files.dedup_by(|a, b| a.rel == b.rel);
    files
}

// ── Trigrams ─────────────────────────────────────────────────────────────

/// The distinct trigrams of one file at a time: a bit per possible trigram,
/// and the list of those set, which is what gets cleared afterwards.
struct TrigramSet {
    bits: Vec<u64>,
    seen: Vec<u32>,
}

impl TrigramSet {
    fn new() -> Self {
        Self {
            bits: vec![0; 1 << 18],
            seen: Vec::new(),
        }
    }

    /// Collect the trigrams of `bytes` into `seen`. ASCII letters are
    /// lowered; a trigram never spans a line, since a query never does.
    fn fill(&mut self, bytes: &[u8]) {
        for &trigram in &self.seen {
            self.bits[(trigram >> 6) as usize] &= !(1u64 << (trigram & 63));
        }
        self.seen.clear();
        if bytes.len() < 3 {
            return;
        }
        let mut a = bytes[0].to_ascii_lowercase();
        let mut b = bytes[1].to_ascii_lowercase();
        for &c in &bytes[2..] {
            let c = c.to_ascii_lowercase();
            if a != b'\n' && b != b'\n' && c != b'\n' {
                let trigram = (u32::from(a) << 16) | (u32::from(b) << 8) | u32::from(c);
                let word = &mut self.bits[(trigram >> 6) as usize];
                let bit = 1u64 << (trigram & 63);
                if *word & bit == 0 {
                    *word |= bit;
                    self.seen.push(trigram);
                }
            }
            a = b;
            b = c;
        }
    }
}

/// The trigrams every match of `query` holds, as the index spells them.
/// A case-insensitive search uses only all-ASCII trigrams: other letters
/// change bytes with their case.
pub(crate) fn query_trigrams(query: &str, case_insensitive: bool) -> Vec<u32> {
    let bytes = query.as_bytes();
    let mut trigrams: Vec<u32> = bytes
        .windows(3)
        .filter(|window| !window.contains(&b'\n'))
        .filter(|window| !case_insensitive || window.iter().all(u8::is_ascii))
        .map(|window| {
            window.iter().fold(0u32, |acc, b| {
                (acc << 8) | u32::from(b.to_ascii_lowercase())
            })
        })
        .collect();
    trigrams.sort_unstable();
    trigrams.dedup();
    trigrams
}

fn write_varint(out: &mut impl Write, mut value: u64) -> io::Result<()> {
    loop {
        let byte = (value & 0x7f) as u8;
        value >>= 7;
        if value == 0 {
            return out.write_all(&[byte]);
        }
        out.write_all(&[byte | 0x80])?;
    }
}

fn read_varint(input: &mut impl Read) -> io::Result<Option<u64>> {
    let mut value = 0u64;
    let mut shift = 0;
    let mut byte = [0u8; 1];
    loop {
        if input.read(&mut byte)? == 0 {
            return if shift == 0 {
                Ok(None)
            } else {
                Err(io::ErrorKind::UnexpectedEof.into())
            };
        }
        value |= u64::from(byte[0] & 0x7f) << shift;
        if byte[0] & 0x80 == 0 {
            return Ok(Some(value));
        }
        shift += 7;
        if shift > 63 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "varint too long",
            ));
        }
    }
}

/// File ids in ascending order, as gaps.
fn decode_ids(mut bytes: &[u8], count: usize) -> io::Result<Vec<u32>> {
    let mut ids = Vec::with_capacity(count);
    let mut last = 0u64;
    while let Some(gap) = read_varint(&mut bytes)? {
        last += gap;
        ids.push(last as u32);
    }
    Ok(ids)
}

// ── Building ─────────────────────────────────────────────────────────────

/// One sorted run of the build: for each trigram, the files of one chunk
/// that hold it.
struct RunReader {
    input: BufReader<File>,
    trigram: u32,
    ids: Vec<u32>,
}

impl RunReader {
    fn open(path: &Path) -> io::Result<Option<Self>> {
        let mut run = Self {
            input: BufReader::new(File::open(path)?),
            trigram: 0,
            ids: Vec::new(),
        };
        Ok(if run.advance()? { Some(run) } else { None })
    }

    /// Read the next trigram's group; `false` at the end.
    fn advance(&mut self) -> io::Result<bool> {
        let Some(trigram) = read_varint(&mut self.input)? else {
            return Ok(false);
        };
        let count = read_varint(&mut self.input)?.ok_or(io::ErrorKind::UnexpectedEof)?;
        self.trigram = trigram as u32;
        self.ids.clear();
        let mut last = 0u64;
        for _ in 0..count {
            last += read_varint(&mut self.input)?.ok_or(io::ErrorKind::UnexpectedEof)?;
            self.ids.push(last as u32);
        }
        Ok(true)
    }
}

/// Read the files `first..` of one chunk and write their sorted
/// (trigram, file) pairs as a run. Returns each file's flags.
fn write_run(root: &Path, files: &[Walked], first: usize, path: &Path) -> io::Result<Vec<u32>> {
    let mut set = TrigramSet::new();
    let mut pairs: Vec<u64> = Vec::new();
    let mut flags = Vec::with_capacity(files.len());
    for (at, file) in files.iter().enumerate() {
        let id = (first + at) as u64;
        if file.stamp.size > MAX_INDEXED_FILE {
            flags.push(FLAG_ALWAYS);
            continue;
        }
        let Ok(bytes) = std::fs::read(root.join(&file.rel)) else {
            flags.push(FLAG_ALWAYS);
            continue;
        };
        if bytes[..bytes.len().min(BINARY_SNIFF)].contains(&0) {
            flags.push(FLAG_BINARY);
            continue;
        }
        flags.push(0);
        set.fill(&bytes);
        pairs.extend(set.seen.iter().map(|&t| (u64::from(t) << 32) | id));
    }
    pairs.sort_unstable();

    let mut out = BufWriter::new(File::create(path)?);
    let mut at = 0;
    while at < pairs.len() {
        let trigram = pairs[at] >> 32;
        let end = at + pairs[at..].partition_point(|pair| pair >> 32 == trigram);
        write_varint(&mut out, trigram)?;
        write_varint(&mut out, (end - at) as u64)?;
        let mut last = 0u64;
        for pair in &pairs[at..end] {
            let id = pair & 0xffff_ffff;
            write_varint(&mut out, id - last)?;
            last = id;
        }
        at = end;
    }
    out.flush()?;
    Ok(flags)
}

/// Build the index of `root` into `out`, replacing what is there. The
/// work is done beside `out` and moved into place at the end, so a reader
/// sees the old index or the new one, never a part.
pub(crate) fn build(root: &Path, out: &Path) -> io::Result<()> {
    let started = SystemTime::now();
    let dir = out
        .parent()
        .ok_or_else(|| io::Error::other("index path has no directory"))?;
    std::fs::create_dir_all(dir)?;
    remove_stale_builds(dir);
    let work = tempfile::Builder::new().prefix("build-").tempdir_in(dir)?;

    let files = walk(root);
    let chunk = files.len().div_ceil(MAX_RUNS).max(MIN_CHUNK_FILES);
    let chunks = files.len().div_ceil(chunk);
    let next = AtomicUsize::new(0);
    let results: Mutex<Vec<Option<io::Result<Vec<u32>>>>> =
        Mutex::new((0..chunks).map(|_| None).collect());
    let run_path = |c: usize| work.path().join(format!("run-{c}"));
    std::thread::scope(|scope| {
        for _ in 0..threads().min(chunks.max(1)) {
            scope.spawn(|| {
                loop {
                    let c = next.fetch_add(1, Ordering::Relaxed);
                    if c >= chunks {
                        break;
                    }
                    let first = c * chunk;
                    let end = (first + chunk).min(files.len());
                    let done = write_run(root, &files[first..end], first, &run_path(c));
                    if let Ok(mut results) = results.lock() {
                        results[c] = Some(done);
                    }
                }
            });
        }
    });
    let mut flags: Vec<u32> = Vec::with_capacity(files.len());
    let results = results
        .into_inner()
        .map_err(|_| io::Error::other("an index worker panicked"))?;
    for result in results {
        flags.extend(result.ok_or_else(|| io::Error::other("an index worker stopped"))??);
    }
    for (file, flags) in files.iter().zip(flags.iter_mut()) {
        let settled = started
            .duration_since(file.stamp.modified())
            .is_ok_and(|age| age >= RACY_WINDOW);
        if !settled {
            *flags |= FLAG_RACY;
        }
    }

    // Header, file table and paths, then the posting lists as the merge
    // produces them, then the dictionary that points into them.
    let tmp = work.path().join("index");
    let mut index = BufWriter::new(File::create(&tmp)?);
    index.write_all(&[0u8; HEADER_LEN as usize])?;
    let table_off = HEADER_LEN;
    let mut path_at = 0u32;
    for (file, flags) in files.iter().zip(&flags) {
        index.write_all(&path_at.to_le_bytes())?;
        index.write_all(&(file.rel.len() as u32).to_le_bytes())?;
        index.write_all(&file.stamp.secs.to_le_bytes())?;
        index.write_all(&file.stamp.nanos.to_le_bytes())?;
        index.write_all(&flags.to_le_bytes())?;
        index.write_all(&file.stamp.size.to_le_bytes())?;
        path_at += file.rel.len() as u32;
    }
    let paths_off = table_off + (files.len() * TABLE_ENTRY_LEN) as u64;
    for file in &files {
        index.write_all(file.rel.as_bytes())?;
    }
    let paths_len = u64::from(path_at);
    let postings_off = paths_off + paths_len;

    let mut runs: Vec<RunReader> = Vec::new();
    for c in 0..chunks {
        if let Some(run) = RunReader::open(&run_path(c))? {
            runs.push(run);
        }
    }
    // Runs hold ascending file ranges, so taking equal trigrams in run
    // order gives each list in ascending file order.
    let mut heap: BinaryHeap<Reverse<(u32, usize)>> = runs
        .iter()
        .enumerate()
        .map(|(at, run)| Reverse((run.trigram, at)))
        .collect();
    let mut dict: Vec<(u32, u32, u64)> = Vec::new();
    let mut postings_len = 0u64;
    let mut list: Vec<u8> = Vec::new();
    while let Some(&Reverse((trigram, _))) = heap.peek() {
        list.clear();
        let mut count = 0u32;
        let mut last = 0u64;
        while let Some(&Reverse((next, at))) = heap.peek() {
            if next != trigram {
                break;
            }
            heap.pop();
            for &id in &runs[at].ids {
                write_varint(&mut list, u64::from(id) - last)?;
                last = u64::from(id);
            }
            count += runs[at].ids.len() as u32;
            if runs[at].advance()? {
                heap.push(Reverse((runs[at].trigram, at)));
            }
        }
        index.write_all(&list)?;
        dict.push((trigram, count, postings_len));
        postings_len += list.len() as u64;
    }
    drop(runs);
    let dict_off = postings_off + postings_len;
    for (trigram, count, offset) in &dict {
        index.write_all(&trigram.to_le_bytes())?;
        index.write_all(&count.to_le_bytes())?;
        index.write_all(&offset.to_le_bytes())?;
    }

    let mut header = Vec::with_capacity(HEADER_LEN as usize);
    header.extend_from_slice(MAGIC);
    header.extend_from_slice(&VERSION.to_le_bytes());
    header.extend_from_slice(&(files.len() as u32).to_le_bytes());
    header.extend_from_slice(&(dict.len() as u32).to_le_bytes());
    header.extend_from_slice(&0u32.to_le_bytes());
    for value in [
        table_off,
        paths_off,
        paths_len,
        postings_off,
        postings_len,
        dict_off,
    ] {
        header.extend_from_slice(&value.to_le_bytes());
    }
    let mut index = index.into_inner().map_err(|err| err.into_error())?;
    index.seek(SeekFrom::Start(0))?;
    index.write_all(&header)?;
    index.flush()?;
    drop(index);
    std::fs::rename(&tmp, out)
}

/// Remove build directories a build that did not finish left behind.
fn remove_stale_builds(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let stale = entry.file_name().to_string_lossy().starts_with("build-")
            && entry
                .metadata()
                .and_then(|meta| meta.modified())
                .ok()
                .and_then(|at| at.elapsed().ok())
                .is_some_and(|age| age > STALE_BUILD);
        if stale {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

/// Index files being built by this process.
static BUILDING: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

/// Build the index of `root` on a worker thread, unless this process is
/// building it already.
pub(crate) fn ensure_build(root: &Path, index: &Path) {
    {
        let Ok(mut building) = BUILDING.lock() else {
            return;
        };
        if building.iter().any(|path| path == index) {
            return;
        }
        building.push(index.to_path_buf());
    }
    let (root, index) = (root.to_path_buf(), index.to_path_buf());
    std::thread::spawn(move || {
        let started = Instant::now();
        match build(&root, &index) {
            Ok(()) => tracing::info!(
                index = %index.display(),
                ms = started.elapsed().as_millis() as u64,
                "find index built"
            ),
            Err(err) => tracing::warn!(index = %index.display(), %err, "find index build failed"),
        }
        if let Ok(mut building) = BUILDING.lock() {
            building.retain(|path| *path != index);
        }
    });
}

/// Whether this process is building `index` right now.
#[cfg(test)]
pub(crate) fn building(index: &Path) -> bool {
    BUILDING
        .lock()
        .is_ok_and(|building| building.iter().any(|path| path == index))
}

// ── Reading ──────────────────────────────────────────────────────────────

#[derive(Debug)]
struct Entry {
    rel: String,
    stamp: Stamp,
    flags: u32,
}

/// An index opened for searching: the file table in memory, the posting
/// lists read from the file as queries need them.
#[derive(Debug)]
struct Index {
    file: Mutex<File>,
    /// Sorted by path, as [`walk`] lists the tree.
    files: Vec<Entry>,
    trigrams: u64,
    postings_off: u64,
    postings_len: u64,
    dict_off: u64,
}

fn le_u32(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(bytes[at..at + 4].try_into().expect("four bytes"))
}

fn le_u64(bytes: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(bytes[at..at + 8].try_into().expect("eight bytes"))
}

fn invalid(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what.to_string())
}

impl Index {
    fn open(path: &Path) -> io::Result<Self> {
        let mut file = File::open(path)?;
        let len = file.metadata()?.len();
        let mut header = [0u8; HEADER_LEN as usize];
        file.read_exact(&mut header)?;
        if &header[..8] != MAGIC || le_u32(&header, 8) != VERSION {
            return Err(invalid("not a find index of this version"));
        }
        let count = le_u32(&header, 12) as usize;
        let trigrams = u64::from(le_u32(&header, 16));
        let [
            table_off,
            paths_off,
            paths_len,
            postings_off,
            postings_len,
            dict_off,
        ] = [24, 32, 40, 48, 56, 64].map(|at| le_u64(&header, at));
        let table_len = (count * TABLE_ENTRY_LEN) as u64;
        if table_off != HEADER_LEN
            || paths_off != table_off + table_len
            || postings_off != paths_off + paths_len
            || dict_off != postings_off + postings_len
            || len != dict_off + trigrams * DICT_ENTRY_LEN as u64
        {
            return Err(invalid("find index is cut short or damaged"));
        }
        let mut table = vec![0u8; table_len as usize];
        file.read_exact(&mut table)?;
        let mut paths = vec![0u8; paths_len as usize];
        file.read_exact(&mut paths)?;
        let mut files = Vec::with_capacity(count);
        for entry in table.as_chunks::<TABLE_ENTRY_LEN>().0 {
            let at = le_u32(entry, 0) as usize;
            let rel = paths
                .get(at..at + le_u32(entry, 4) as usize)
                .and_then(|bytes| std::str::from_utf8(bytes).ok())
                .ok_or_else(|| invalid("find index holds a bad path"))?;
            files.push(Entry {
                rel: rel.to_string(),
                stamp: Stamp {
                    secs: i64::from_le_bytes(entry[8..16].try_into().expect("eight bytes")),
                    nanos: le_u32(entry, 16),
                    size: le_u64(entry, 24),
                },
                flags: le_u32(entry, 20),
            });
        }
        Ok(Self {
            file: Mutex::new(file),
            files,
            trigrams,
            postings_off,
            postings_len,
            dict_off,
        })
    }

    fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
        let mut file = self
            .file
            .lock()
            .map_err(|_| io::Error::other("index reader poisoned"))?;
        file.seek(SeekFrom::Start(offset))?;
        file.read_exact(buf)
    }

    fn dict_entry(&self, at: u64) -> io::Result<(u32, u32, u64)> {
        let mut entry = [0u8; DICT_ENTRY_LEN];
        self.read_at(self.dict_off + at * DICT_ENTRY_LEN as u64, &mut entry)?;
        Ok((le_u32(&entry, 0), le_u32(&entry, 4), le_u64(&entry, 8)))
    }

    /// Where `trigram`'s list is: (files in it, offset, bytes). `None`
    /// when no indexed file holds the trigram.
    fn lookup(&self, trigram: u32) -> io::Result<Option<(u32, u64, u64)>> {
        let (mut low, mut high) = (0u64, self.trigrams);
        while low < high {
            let mid = low + (high - low) / 2;
            let (found, count, offset) = self.dict_entry(mid)?;
            match found.cmp(&trigram) {
                std::cmp::Ordering::Less => low = mid + 1,
                std::cmp::Ordering::Greater => high = mid,
                std::cmp::Ordering::Equal => {
                    let end = if mid + 1 < self.trigrams {
                        self.dict_entry(mid + 1)?.2
                    } else {
                        self.postings_len
                    };
                    return Ok(Some((count, offset, end.saturating_sub(offset))));
                }
            }
        }
        Ok(None)
    }

    /// The indexed files that hold every one of `trigrams`, ascending.
    /// `None` when there is no trigram to go by: any file may match.
    fn candidates(&self, trigrams: &[u32]) -> io::Result<Option<Vec<u32>>> {
        if trigrams.is_empty() {
            return Ok(None);
        }
        let mut lists = Vec::with_capacity(trigrams.len());
        for &trigram in trigrams {
            match self.lookup(trigram)? {
                Some(list) => lists.push(list),
                None => return Ok(Some(Vec::new())),
            }
        }
        lists.sort_unstable();
        let mut found: Option<Vec<u32>> = None;
        for (count, offset, len) in lists.into_iter().take(MAX_LISTS) {
            let mut bytes = vec![0u8; len as usize];
            self.read_at(self.postings_off + offset, &mut bytes)?;
            let ids = decode_ids(&bytes, count as usize)?;
            let next = match found {
                None => ids,
                Some(have) => intersect(&have, &ids),
            };
            if next.is_empty() {
                return Ok(Some(next));
            }
            found = Some(next);
        }
        Ok(found)
    }
}

fn intersect(a: &[u32], b: &[u32]) -> Vec<u32> {
    let mut both = Vec::with_capacity(a.len().min(b.len()));
    let (mut i, mut j) = (0, 0);
    while i < a.len() && j < b.len() {
        match a[i].cmp(&b[j]) {
            std::cmp::Ordering::Less => i += 1,
            std::cmp::Ordering::Greater => j += 1,
            std::cmp::Ordering::Equal => {
                both.push(a[i]);
                i += 1;
                j += 1;
            }
        }
    }
    both
}

/// The index last opened, kept while its file is the same one: reading
/// the file table again for every search would cost more than the search.
struct Opened {
    path: PathBuf,
    len: u64,
    modified: Option<SystemTime>,
    index: Arc<Index>,
}

static OPENED: Mutex<Vec<Opened>> = Mutex::new(Vec::new());
const OPENED_KEPT: usize = 2;

/// Open `path`, or hand back the copy already open. `None` when there is
/// no index, or not one this version can read.
fn open_cached(path: &Path) -> Option<Arc<Index>> {
    let meta = std::fs::metadata(path).ok()?;
    let (len, modified) = (meta.len(), meta.modified().ok());
    let mut opened = OPENED.lock().ok()?;
    if let Some(at) = opened.iter().position(|o| o.path == path) {
        if opened[at].len == len && opened[at].modified == modified {
            return Some(Arc::clone(&opened[at].index));
        }
        opened.remove(at);
    }
    let index = Arc::new(Index::open(path).ok()?);
    opened.insert(
        0,
        Opened {
            path: path.to_path_buf(),
            len,
            modified,
            index: Arc::clone(&index),
        },
    );
    opened.truncate(OPENED_KEPT);
    Some(index)
}

// ── Matching ─────────────────────────────────────────────────────────────

/// The query as a pattern over a file's bytes. It is the search `rg` runs
/// for `:find`: a fixed string, case ignored unless the query has an
/// upper-case letter, and for a word search only where no word character
/// is on either side.
pub(crate) struct Matcher {
    regex: regex::bytes::Regex,
}

impl Matcher {
    pub(crate) fn new(query: &str, word: bool, case_insensitive: bool) -> Result<Self, String> {
        let mut pattern = String::new();
        for ch in query.chars() {
            let literal = regex::escape(ch.encode_utf8(&mut [0u8; 4]));
            if !case_insensitive {
                pattern.push_str(&literal);
            } else if ch.is_ascii() {
                // The index lowers ASCII letters only, so an ASCII letter
                // matches only its ASCII other case here too.
                pattern.push_str(&format!("(?i-u:{literal})"));
            } else {
                pattern.push_str(&format!("(?i:{literal})"));
            }
        }
        if word {
            pattern = format!(r"\b{{start-half}}(?:{pattern})\b{{end-half}}");
        }
        regex::bytes::Regex::new(&pattern)
            .map(|regex| Self { regex })
            .map_err(|err| err.to_string())
    }

    /// The lines of `bytes` that match, one hit per line at its first
    /// match. A binary file has none, and a NUL byte ends the search.
    fn hits(&self, path: &str, bytes: &[u8], hits: &mut Vec<FindHit>) {
        if bytes[..bytes.len().min(BINARY_SNIFF)].contains(&0) {
            return;
        }
        let text = match bytes.iter().position(|&b| b == 0) {
            Some(nul) => &bytes[..nul],
            None => bytes,
        };
        let mut line = 1u32;
        let mut line_start = 0usize;
        let mut scanned = 0usize;
        let mut last_hit_line = 0u32;
        for found in self.regex.find_iter(text) {
            for (at, _) in text[scanned..found.start()]
                .iter()
                .enumerate()
                .filter(|(_, b)| **b == b'\n')
            {
                line += 1;
                line_start = scanned + at + 1;
            }
            scanned = found.start();
            if line == last_hit_line {
                continue;
            }
            last_hit_line = line;
            let line_end = text[found.start()..]
                .iter()
                .position(|&b| b == b'\n')
                .map_or(text.len(), |at| found.start() + at);
            let content = String::from_utf8_lossy(&text[line_start..line_end]);
            hits.push(FindHit {
                path: PathBuf::from(path),
                line,
                column: (found.start() - line_start + 1) as u32,
                text: content.trim_end_matches('\r').to_string(),
            });
        }
    }
}

/// How a search over the index ended.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    /// Every file that can match was read.
    Done {
        /// The hit limit stopped the search.
        truncated: bool,
        /// Files whose hits were reported before the tree was checked and
        /// that are no longer part of it (deleted, or ignored since the
        /// index was built): their hits are to be dropped.
        retract: Vec<String>,
    },
    /// There is no index to search (yet); nothing was reported.
    NoIndex,
}

/// What one search does, for the tests and the profile log.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SearchStats {
    /// Files in the tree now.
    pub files: usize,
    /// Files read: the index's candidates plus the new and changed ones.
    pub read: usize,
    /// Files new, changed or gone since the index was built.
    pub changed: usize,
    /// The index was found too far behind and is being built again.
    pub rebuilding: bool,
    /// Milliseconds until the index's own candidates had been read, which
    /// is when their hits are on screen.
    pub first_ms: u64,
}

/// Whether so many files have changed that the index should be built
/// again: each one is read by every search until then.
fn worth_rebuilding(changed: usize, files: usize) -> bool {
    changed > 0 && (changed >= 200 || changed * 10 >= files)
}

/// Search `root` for `query` through the index at `index`, handing hits to
/// `emit` as files are read (it returns `false` to stop). Errors come
/// before the first hit, so the caller can still search another way.
///
/// It answers in two steps. First the files the index names for the query
/// are read, as they are now, and their hits reported: that takes a few
/// milliseconds. Then the tree is walked and checked against the index,
/// and what the first step could not know is put right: files that are new
/// or changed are read too, and files no longer part of the tree are named
/// in `retract`.
pub(crate) fn search(
    root: &Path,
    index: &Path,
    matcher: &Matcher,
    trigrams: &[u32],
    max_hits: usize,
    cancel: &AtomicBool,
    emit: &mut dyn FnMut(Vec<FindHit>) -> bool,
) -> io::Result<(Outcome, SearchStats)> {
    let Some(opened) = open_cached(index) else {
        ensure_build(root, index);
        return Ok((Outcome::NoIndex, SearchStats::default()));
    };
    let started = Instant::now();
    let candidates = opened.candidates(trigrams)?;
    let mut stats = SearchStats::default();
    let mut left = max_hits;

    // With no trigram to go by there is nothing to read ahead of the walk.
    let mut early = vec![false; opened.files.len()];
    if let Some(ids) = &candidates {
        let files: Vec<&str> = ids
            .iter()
            .filter_map(|&id| opened.files.get(id as usize))
            .map(|entry| entry.rel.as_str())
            .collect();
        for &id in ids {
            if let Some(read) = early.get_mut(id as usize) {
                *read = true;
            }
        }
        let (truncated, sent) = read_and_match(root, &files, matcher, left, cancel, emit);
        stats.read = files.len();
        left -= sent;
        if truncated {
            let retract = Vec::new();
            return Ok((Outcome::Done { truncated, retract }, stats));
        }
    }
    stats.first_ms = started.elapsed().as_millis() as u64;

    // Both lists are sorted by path: walk them together. A file the index
    // does not know, or knows differently, is read whatever the query.
    let now = walk(root);
    stats.files = now.len();
    let mut read: Vec<&str> = Vec::new();
    let mut in_tree = vec![false; opened.files.len()];
    let mut known = opened.files.iter().enumerate().peekable();
    for file in &now {
        let mut entry = None;
        while let Some((id, indexed)) = known.peek() {
            match indexed.rel.as_str().cmp(file.rel.as_str()) {
                std::cmp::Ordering::Less => {
                    // In the index, gone from the tree.
                    stats.changed += 1;
                    known.next();
                }
                std::cmp::Ordering::Equal => {
                    entry = Some((*id, *indexed));
                    known.next();
                    break;
                }
                std::cmp::Ordering::Greater => break,
            }
        }
        let Some((id, indexed)) = entry else {
            stats.changed += 1;
            read.push(&file.rel);
            continue;
        };
        in_tree[id] = true;
        let unread = !early[id];
        if indexed.stamp != file.stamp {
            stats.changed += 1;
            if unread {
                read.push(&file.rel);
            }
        } else if indexed.flags & (FLAG_ALWAYS | FLAG_RACY) != 0 {
            if unread {
                read.push(&file.rel);
            }
        } else if candidates.is_none() && indexed.flags & FLAG_BINARY == 0 {
            read.push(&file.rel);
        }
    }
    stats.changed += known.count();
    stats.read += read.len();
    if worth_rebuilding(stats.changed, now.len().max(opened.files.len())) {
        stats.rebuilding = true;
        ensure_build(root, index);
    }
    let retract: Vec<String> = opened
        .files
        .iter()
        .enumerate()
        .filter(|(id, _)| early[*id] && !in_tree[*id])
        .map(|(_, entry)| entry.rel.clone())
        .collect();

    let (truncated, _) = read_and_match(root, &read, matcher, left, cancel, emit);
    Ok((Outcome::Done { truncated, retract }, stats))
}

/// Read `files` on a few threads and report their hits. Returns whether
/// the hit limit cut the search short, and how many hits were reported.
fn read_and_match(
    root: &Path,
    files: &[&str],
    matcher: &Matcher,
    max_hits: usize,
    cancel: &AtomicBool,
    emit: &mut dyn FnMut(Vec<FindHit>) -> bool,
) -> (bool, usize) {
    let next = AtomicUsize::new(0);
    let stop = AtomicBool::new(false);
    let (tx, rx) = channel::<Vec<FindHit>>();
    let mut sent = 0usize;
    let mut truncated = false;
    std::thread::scope(|scope| {
        for _ in 0..threads().min(files.len().div_ceil(16)).max(1) {
            let tx = tx.clone();
            let (next, stop) = (&next, &stop);
            scope.spawn(move || {
                let mut hits = Vec::new();
                loop {
                    let at = next.fetch_add(1, Ordering::Relaxed);
                    if at >= files.len()
                        || stop.load(Ordering::Relaxed)
                        || cancel.load(Ordering::Relaxed)
                    {
                        break;
                    }
                    let Ok(bytes) = std::fs::read(root.join(files[at])) else {
                        continue;
                    };
                    matcher.hits(files[at], &bytes, &mut hits);
                    if !hits.is_empty() && tx.send(std::mem::take(&mut hits)).is_err() {
                        break;
                    }
                }
            });
        }
        drop(tx);
        for mut hits in rx {
            if stop.load(Ordering::Relaxed) {
                continue;
            }
            if sent + hits.len() > max_hits {
                hits.truncate(max_hits - sent);
                truncated = true;
            }
            sent += hits.len();
            let wanted = hits.is_empty() || emit(hits);
            if truncated || !wanted {
                stop.store(true, Ordering::Relaxed);
            }
        }
    });
    (truncated, sent)
}

/// Every file a search covers, read and matched with no index: what the
/// index's answer must equal.
#[cfg(test)]
pub(crate) fn search_without_index(root: &Path, matcher: &Matcher) -> Vec<FindHit> {
    let files = walk(root);
    let files: Vec<&str> = files.iter().map(|file| file.rel.as_str()).collect();
    let mut all = Vec::new();
    let _ = read_and_match(
        root,
        &files,
        matcher,
        usize::MAX,
        &AtomicBool::new(false),
        &mut |hits| {
            all.extend(hits);
            true
        },
    );
    all
}

/// Paths the index at `index` lists, for the tests.
#[cfg(test)]
pub(crate) fn indexed_paths(index: &Path) -> std::collections::HashSet<String> {
    Index::open(index)
        .map(|index| index.files.into_iter().map(|entry| entry.rel).collect())
        .unwrap_or_default()
}
