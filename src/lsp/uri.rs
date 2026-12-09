//! `file://` URIs: the only way a language server names a file.
//!
//! Paths are percent-encoded byte by byte, so a space, a `#` or a
//! non-ASCII name survives the trip in both directions.

use std::path::{Path, PathBuf};

/// The `file://` URI for an absolute path. `None` for a relative one: a
/// server would resolve it against something we do not control.
pub fn path_to_uri(path: &Path) -> Option<String> {
    if !path.is_absolute() {
        return None;
    }
    let bytes = path_bytes(path);
    let mut uri = String::with_capacity(bytes.len() + 8);
    uri.push_str("file://");
    if bytes.first() != Some(&b'/') {
        // `C:/dir` becomes `/C:/dir`.
        uri.push('/');
    }
    for (idx, byte) in bytes.iter().copied().enumerate() {
        let drive_colon = cfg!(windows) && byte == b':' && idx == 1;
        if byte.is_ascii_alphanumeric()
            || matches!(byte, b'-' | b'.' | b'_' | b'~' | b'/')
            || drive_colon
        {
            uri.push(byte as char);
        } else {
            uri.push('%');
            uri.push(hex_digit(byte >> 4));
            uri.push(hex_digit(byte & 0x0f));
        }
    }
    Some(uri)
}

/// The path a `file://` URI names. `None` for any other scheme, or for a
/// host other than this machine.
pub fn uri_to_path(uri: &str) -> Option<PathBuf> {
    let (scheme, rest) = uri.split_once(':')?;
    if !scheme.eq_ignore_ascii_case("file") {
        return None;
    }
    let path = match rest.strip_prefix("//") {
        Some(after) => {
            let slash = after.find('/')?;
            let host = &after[..slash];
            if !host.is_empty() && !host.eq_ignore_ascii_case("localhost") {
                return None;
            }
            &after[slash..]
        }
        // `file:/path`, which some tools write.
        None if rest.starts_with('/') => rest,
        None => return None,
    };
    // A query or fragment is not part of the file name.
    let path = path.split(['?', '#']).next().unwrap_or(path);
    let bytes = percent_decode(path);
    Some(bytes_to_path(bytes))
}

fn hex_digit(nibble: u8) -> char {
    char::from_digit(u32::from(nibble), 16)
        .unwrap_or('0')
        .to_ascii_uppercase()
}

fn hex_value(byte: u8) -> Option<u8> {
    char::from(byte)
        .to_digit(16)
        .and_then(|digit| u8::try_from(digit).ok())
}

/// Decode `%XX` runs. A `%` that is not followed by two hex digits is
/// kept as it is.
fn percent_decode(text: &str) -> Vec<u8> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut idx = 0;
    while idx < bytes.len() {
        if bytes[idx] == b'%'
            && let (Some(high), Some(low)) = (
                bytes.get(idx + 1).copied().and_then(hex_value),
                bytes.get(idx + 2).copied().and_then(hex_value),
            )
        {
            out.push((high << 4) | low);
            idx += 3;
            continue;
        }
        out.push(bytes[idx]);
        idx += 1;
    }
    out
}

#[cfg(unix)]
fn path_bytes(path: &Path) -> Vec<u8> {
    use std::os::unix::ffi::OsStrExt;
    path.as_os_str().as_bytes().to_vec()
}

#[cfg(not(unix))]
fn path_bytes(path: &Path) -> Vec<u8> {
    path.to_string_lossy().replace('\\', "/").into_bytes()
}

#[cfg(unix)]
fn bytes_to_path(bytes: Vec<u8>) -> PathBuf {
    use std::os::unix::ffi::OsStringExt;
    PathBuf::from(std::ffi::OsString::from_vec(bytes))
}

#[cfg(not(unix))]
fn bytes_to_path(bytes: Vec<u8>) -> PathBuf {
    let text = String::from_utf8_lossy(&bytes).into_owned();
    // `/C:/dir` names `C:\dir`.
    let has_drive = matches!(
        text.as_bytes(),
        [b'/', drive, b':', ..] if drive.is_ascii_alphabetic()
    );
    let text = if has_drive { &text[1..] } else { text.as_str() };
    PathBuf::from(text.replace('/', "\\"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn plain_paths_pass_through() {
        assert_eq!(
            path_to_uri(Path::new("/usr/include/stdio.h")).as_deref(),
            Some("file:///usr/include/stdio.h")
        );
        assert_eq!(
            uri_to_path("file:///usr/include/stdio.h"),
            Some(PathBuf::from("/usr/include/stdio.h"))
        );
    }

    #[cfg(unix)]
    #[test]
    fn spaces_reserved_characters_and_non_ascii_are_encoded() {
        let path = Path::new("/tmp/My Project/a+b#1?/naïve/日本.cpp");
        let uri = path_to_uri(path).expect("absolute");
        assert_eq!(
            uri,
            "file:///tmp/My%20Project/a%2Bb%231%3F/na%C3%AFve/%E6%97%A5%E6%9C%AC.cpp"
        );
        assert_eq!(uri_to_path(&uri), Some(path.to_path_buf()));
    }

    #[cfg(unix)]
    #[test]
    fn a_percent_sign_in_a_name_round_trips() {
        let path = Path::new("/tmp/100%/50%25.c");
        let uri = path_to_uri(path).expect("absolute");
        assert_eq!(uri, "file:///tmp/100%25/50%2525.c");
        assert_eq!(uri_to_path(&uri), Some(path.to_path_buf()));
    }

    #[cfg(unix)]
    #[test]
    fn bytes_that_are_not_utf8_round_trip() {
        use std::os::unix::ffi::OsStringExt;
        let path = PathBuf::from(std::ffi::OsString::from_vec(b"/tmp/caf\xe9.c".to_vec()));
        let uri = path_to_uri(&path).expect("absolute");
        assert_eq!(uri, "file:///tmp/caf%E9.c");
        assert_eq!(uri_to_path(&uri), Some(path));
    }

    #[test]
    fn relative_paths_have_no_uri() {
        assert_eq!(path_to_uri(Path::new("src/main.c")), None);
        assert_eq!(path_to_uri(Path::new("")), None);
    }

    #[cfg(unix)]
    #[test]
    fn decoding_is_lenient_about_how_others_encode() {
        // Lower-case hex, characters we would have encoded, a localhost
        // authority, the single-slash form, and a stray percent sign.
        assert_eq!(
            uri_to_path("file:///a%2fb/c%20d"),
            Some(PathBuf::from("/a/b/c d"))
        );
        assert_eq!(
            uri_to_path("file:///a b/c++.h"),
            Some(PathBuf::from("/a b/c++.h"))
        );
        assert_eq!(
            uri_to_path("file://localhost/etc/hosts"),
            Some(PathBuf::from("/etc/hosts"))
        );
        assert_eq!(
            uri_to_path("FILE:/etc/hosts"),
            Some(PathBuf::from("/etc/hosts"))
        );
        assert_eq!(
            uri_to_path("file:///tmp/100%/x%zz"),
            Some(PathBuf::from("/tmp/100%/x%zz"))
        );
        assert_eq!(
            uri_to_path("file:///tmp/a.c#L10"),
            Some(PathBuf::from("/tmp/a.c"))
        );
    }

    #[test]
    fn other_schemes_and_hosts_are_not_paths() {
        assert_eq!(uri_to_path("https://example.com/a.c"), None);
        assert_eq!(uri_to_path("untitled:Untitled-1"), None);
        assert_eq!(uri_to_path("file://server/share/a.c"), None);
        assert_eq!(uri_to_path("file:relative/a.c"), None);
        assert_eq!(uri_to_path("no scheme at all"), None);
        assert_eq!(uri_to_path("file://"), None);
    }
}
