//! Choosing a symbol on a line of C-family source, and finding it again.
//!
//! The diff cursor has a line and no column, so "the symbol under the
//! cursor" starts as "the identifiers on this line". These functions list
//! them, and turn a chosen one into the byte column of the same occurrence
//! on the matching line of the document the server holds. That line can
//! differ from the displayed one in its tabs, never in its identifiers.

use std::ops::Range;

/// An identifier (or an `#include` target) on a line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ident {
    pub name: String,
    /// Byte range of the name within its line.
    pub range: Range<usize>,
    /// Which occurrence of `name` on the line this is, from zero.
    pub occurrence: usize,
}

/// Why a symbol could not be placed in a document.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocateError {
    /// The document has fewer lines than the one asked for.
    LineOutOfRange,
    /// The line does not hold the name: the file is not the one the diff
    /// was made from.
    NotOnLine,
}

impl std::fmt::Display for LocateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the file no longer matches the diff")
    }
}

/// Every identifier on `line`, in order, keywords included. Text inside
/// string and character literals and after `//` is skipped, as are
/// numbers. On an `#include` line the header name is the one result.
pub fn identifiers(line: &str) -> Vec<Ident> {
    if let Some(include) = include_target(line) {
        return vec![include];
    }
    let bytes = line.as_bytes();
    let mut found: Vec<Ident> = Vec::new();
    let mut idx = 0;
    let mut directive_pending = line.trim_start().starts_with('#');
    while idx < bytes.len() {
        let byte = bytes[idx];
        match byte {
            b'/' if bytes.get(idx + 1) == Some(&b'/') => break,
            b'/' if bytes.get(idx + 1) == Some(&b'*') => {
                idx = line[idx + 2..]
                    .find("*/")
                    .map_or(bytes.len(), |end| idx + 2 + end + 2);
            }
            b'"' | b'\'' => idx = skip_literal(bytes, idx),
            _ if byte.is_ascii_digit() => {
                // A number, with whatever suffix or exponent it carries.
                idx += 1;
                while idx < bytes.len()
                    && (is_ident_byte(bytes[idx])
                        || bytes[idx] == b'.'
                        || (matches!(bytes[idx], b'+' | b'-')
                            && matches!(bytes[idx - 1], b'e' | b'E' | b'p' | b'P'))
                        // `1'000'000`: a digit separator, not a character.
                        || (bytes[idx] == b'\''
                            && bytes.get(idx + 1).is_some_and(u8::is_ascii_alphanumeric)))
                {
                    idx += 1;
                }
            }
            _ if is_ident_start(byte) => {
                let start = idx;
                while idx < bytes.len() && is_ident_byte(bytes[idx]) {
                    idx += 1;
                }
                // A prefix glued to a literal (`u8"x"`, `L'c'`, `R"(..)"`)
                // is part of the literal.
                if matches!(bytes.get(idx), Some(b'"' | b'\''))
                    && matches!(
                        &line[start..idx],
                        "u8" | "u" | "U" | "L" | "R" | "u8R" | "uR" | "UR" | "LR"
                    )
                {
                    continue;
                }
                if std::mem::take(&mut directive_pending) {
                    // `define` in `#define`, `ifdef` in `# ifdef`.
                    continue;
                }
                let name = &line[start..idx];
                let occurrence = found.iter().filter(|other| other.name == name).count();
                found.push(Ident {
                    name: name.to_string(),
                    range: start..idx,
                    occurrence,
                });
            }
            _ => idx += 1,
        }
    }
    found
}

/// The symbols worth offering on `line`: its identifiers without keywords,
/// each name once, at its first occurrence.
pub fn candidates(line: &str) -> Vec<Ident> {
    let mut seen: Vec<String> = Vec::new();
    identifiers(line)
        .into_iter()
        .filter(|ident| !is_keyword(&ident.name))
        .filter(|ident| {
            if seen.contains(&ident.name) {
                false
            } else {
                seen.push(ident.name.clone());
                true
            }
        })
        .collect()
}

/// The identifier covering byte `offset` of `line`; the end of the line
/// counts for a name that ends there. Keywords are returned too: asking
/// about one is the user's call.
pub fn identifier_at(line: &str, offset: usize) -> Option<Ident> {
    identifiers(line).into_iter().find(|ident| {
        ident.range.contains(&offset) || (offset == line.len() && ident.range.end == offset)
    })
}

/// [`identifier_at`] for an offset counted in characters, which is how a
/// mouse position in the diff is recorded.
pub fn identifier_at_char(line: &str, char_offset: usize) -> Option<Ident> {
    let byte_offset = line
        .char_indices()
        .nth(char_offset)
        .map_or(line.len(), |(idx, _)| idx);
    identifier_at(line, byte_offset)
}

/// Line `line_number` (from one) of `text`, without its line ending.
pub fn line_of(text: &str, line_number: u32) -> Option<&str> {
    let index = usize::try_from(line_number).ok()?.checked_sub(1)?;
    let mut lines = text.split('\n');
    let line = lines.nth(index)?;
    // A final newline does not start another line.
    if line.is_empty() && index > 0 && lines.next().is_none() {
        return None;
    }
    Some(line.strip_suffix('\r').unwrap_or(line))
}

/// The byte column of `name` on `doc_line`: its `occurrence`-th appearance
/// as a whole identifier, else its first. `None` when the line does not
/// hold the name.
pub fn column_in_line(doc_line: &str, name: &str, occurrence: usize) -> Option<usize> {
    let matches: Vec<Ident> = identifiers(doc_line)
        .into_iter()
        .filter(|ident| ident.name == name)
        .collect();
    if let Some(ident) = matches.get(occurrence).or_else(|| matches.first()) {
        return Some(ident.range.start);
    }
    // A header name is not an identifier; it is found as text. A plain
    // name is not: `area` must not land inside `total_area`.
    let plain = !name.is_empty() && name.bytes().all(is_ident_byte);
    if plain { None } else { doc_line.find(name) }
}

/// The byte column of `name` on line `line_number` (from one) of the
/// document text sent to the server.
pub fn locate(
    doc_text: &str,
    line_number: u32,
    name: &str,
    occurrence: usize,
) -> Result<usize, LocateError> {
    let line = line_of(doc_text, line_number).ok_or(LocateError::LineOutOfRange)?;
    column_in_line(line, name, occurrence).ok_or(LocateError::NotOnLine)
}

fn is_ident_start(byte: u8) -> bool {
    byte.is_ascii_alphabetic() || byte == b'_' || byte >= 0x80
}

fn is_ident_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || byte >= 0x80
}

/// The index just past the string or character literal opening at `start`.
/// An unterminated one runs to the end of the line.
fn skip_literal(bytes: &[u8], start: usize) -> usize {
    let quote = bytes[start];
    let mut idx = start + 1;
    while idx < bytes.len() {
        match bytes[idx] {
            b'\\' => idx += 2,
            byte if byte == quote => return idx + 1,
            _ => idx += 1,
        }
    }
    bytes.len()
}

/// The header named on an `#include` / `#import` line, as the one symbol
/// of that line: a definition request on it opens the header.
fn include_target(line: &str) -> Option<Ident> {
    let rest = line.trim_start().strip_prefix('#')?.trim_start();
    let rest = ["include_next", "include", "import"]
        .iter()
        .find_map(|word| rest.strip_prefix(word))?;
    let after = rest.trim_start();
    let close = match after.as_bytes().first()? {
        b'"' => '"',
        b'<' => '>',
        _ => return None,
    };
    let start = line.len() - after.len() + 1;
    let length = line[start..].find(close)?;
    (length > 0).then(|| Ident {
        name: line[start..start + length].to_string(),
        range: start..start + length,
        occurrence: 0,
    })
}

/// Whether `word` is a keyword of C or C++ rather than a name a program
/// declares. Asking a language server about one gets
/// nothing, so they are left out of the choices.
pub fn is_keyword(word: &str) -> bool {
    KEYWORDS.binary_search(&word).is_ok()
}

/// Sorted, for the binary search.
const KEYWORDS: &[&str] = &[
    "_Alignas",
    "_Alignof",
    "_Atomic",
    "_Bool",
    "_Complex",
    "_Generic",
    "_Imaginary",
    "_Noreturn",
    "_Static_assert",
    "_Thread_local",
    "alignas",
    "alignof",
    "and",
    "and_eq",
    "asm",
    "auto",
    "bitand",
    "bitor",
    "bool",
    "break",
    "case",
    "catch",
    "char",
    "char16_t",
    "char32_t",
    "char8_t",
    "class",
    "co_await",
    "co_return",
    "co_yield",
    "compl",
    "concept",
    "const",
    "const_cast",
    "consteval",
    "constexpr",
    "constinit",
    "continue",
    "decltype",
    "default",
    "delete",
    "do",
    "double",
    "dynamic_cast",
    "else",
    "enum",
    "explicit",
    "export",
    "extern",
    "false",
    "final",
    "float",
    "for",
    "friend",
    "goto",
    "if",
    "inline",
    "int",
    "long",
    "mutable",
    "namespace",
    "new",
    "noexcept",
    "not",
    "not_eq",
    "nullptr",
    "operator",
    "or",
    "or_eq",
    "override",
    "private",
    "protected",
    "public",
    "register",
    "reinterpret_cast",
    "requires",
    "restrict",
    "return",
    "short",
    "signed",
    "sizeof",
    "static",
    "static_assert",
    "static_cast",
    "struct",
    "switch",
    "template",
    "this",
    "thread_local",
    "throw",
    "true",
    "try",
    "typedef",
    "typeid",
    "typename",
    "union",
    "unsigned",
    "using",
    "virtual",
    "void",
    "volatile",
    "wchar_t",
    "while",
    "xor",
    "xor_eq",
];

#[cfg(test)]
mod tests {
    use super::*;

    fn names(line: &str) -> Vec<String> {
        identifiers(line).into_iter().map(|i| i.name).collect()
    }

    fn candidate_names(line: &str) -> Vec<String> {
        candidates(line).into_iter().map(|i| i.name).collect()
    }

    #[test]
    fn the_keyword_table_is_sorted_for_the_search() {
        assert!(KEYWORDS.windows(2).all(|pair| pair[0] < pair[1]));
        assert!(is_keyword("return"));
        assert!(is_keyword("constexpr"));
        assert!(is_keyword("_Bool"));
        assert!(!is_keyword("total_area"));
        assert!(!is_keyword("Return"));
    }

    #[test]
    fn identifiers_are_listed_with_ranges_and_occurrences() {
        let line = "    double t = probe::total_area(c, d) + c;";
        let found = identifiers(line);
        let summary: Vec<(&str, usize, usize)> = found
            .iter()
            .map(|i| (i.name.as_str(), i.range.start, i.occurrence))
            .collect();
        assert_eq!(
            summary,
            vec![
                ("double", 4, 0),
                ("t", 11, 0),
                ("probe", 15, 0),
                ("total_area", 22, 0),
                ("c", 33, 0),
                ("d", 36, 0),
                ("c", 41, 1),
            ]
        );
        for ident in &found {
            assert_eq!(&line[ident.range.clone()], ident.name);
        }
    }

    #[test]
    fn candidates_drop_keywords_and_repeats() {
        assert_eq!(
            candidate_names("    double t = probe::total_area(c, d) + c;"),
            vec!["t", "probe", "total_area", "c", "d"]
        );
        assert_eq!(
            candidate_names("    return static_cast<int>(sizeof(void *));"),
            Vec::<String>::new()
        );
        assert_eq!(
            candidate_names("    if (x == nullptr || !this->ready) return false;"),
            vec!["x", "ready"]
        );
    }

    #[test]
    fn literals_numbers_and_comments_hold_no_identifiers() {
        assert_eq!(
            names(r#"puts("hello world \" still"); // trailing words"#),
            vec!["puts"]
        );
        assert_eq!(names("char c = 'x', d = '\\'';"), vec!["char", "c", "d"]);
        assert_eq!(
            names("x = 0x1Fu + 10e-3f + 1'000 + 2.5L + y1;"),
            vec!["x", "y1"]
        );
        assert_eq!(names("a /* not this */ b /* nor that"), vec!["a", "b"]);
        assert_eq!(
            names(r#"auto s = u8"text" + L'c' + R"(raw)" + u;"#),
            vec!["auto", "s", "u"]
        );
        assert_eq!(names("   // only a comment"), Vec::<String>::new());
        assert_eq!(names(""), Vec::<String>::new());
    }

    #[test]
    fn preprocessor_directive_names_are_not_symbols() {
        assert_eq!(
            names("#define SQUARE(x) ((x) * (x))"),
            vec!["SQUARE", "x", "x", "x"]
        );
        assert_eq!(names("#  ifdef PROBE_SCALE"), vec!["PROBE_SCALE"]);
        assert_eq!(names("#endif"), Vec::<String>::new());
        assert_eq!(
            candidate_names("#if defined(FOO) && BAR > 2"),
            vec!["defined", "FOO", "BAR"]
        );
    }

    #[test]
    fn an_include_line_offers_the_header() {
        let quoted = identifiers("#include \"lib/shape.h\"  // shapes");
        assert_eq!(quoted.len(), 1);
        assert_eq!(quoted[0].name, "lib/shape.h");
        assert_eq!(quoted[0].range, 10..21);

        let angled = identifiers("  #  include <sys/types.h>");
        assert_eq!(angled[0].name, "sys/types.h");
        assert_eq!(
            &"  #  include <sys/types.h>"[angled[0].range.clone()],
            "sys/types.h"
        );

        assert_eq!(
            names("#import <Foundation/Foundation.h>"),
            vec!["Foundation/Foundation.h"]
        );
        // Not an include after all: ordinary identifiers.
        assert_eq!(names("#include MACRO_HEADER"), vec!["MACRO_HEADER"]);
        assert_eq!(names("#include \"unterminated"), Vec::<String>::new());
    }

    #[test]
    fn non_ascii_identifiers_stay_whole() {
        let line = "int größe = länge(größe);";
        assert_eq!(names(line), vec!["int", "größe", "länge", "größe"]);
        let found = identifiers(line);
        assert_eq!(&line[found[1].range.clone()], "größe");
        assert_eq!(found[3].occurrence, 1);
    }

    #[test]
    fn identifier_at_takes_the_one_under_the_offset() {
        let line = "foo(bar, baz)";
        assert_eq!(identifier_at(line, 0).map(|i| i.name), Some("foo".into()));
        assert_eq!(identifier_at(line, 2).map(|i| i.name), Some("foo".into()));
        assert_eq!(identifier_at(line, 4).map(|i| i.name), Some("bar".into()));
        assert_eq!(identifier_at(line, 6).map(|i| i.name), Some("bar".into()));
        // On punctuation between names: nothing.
        assert_eq!(identifier_at(line, 3), None);
        assert_eq!(identifier_at(line, 8), None);
        assert_eq!(identifier_at(line, 99), None);
        // The very end of the line still counts for the last name.
        assert_eq!(
            identifier_at("x = foo", 7).map(|i| i.name),
            Some("foo".into())
        );
    }

    #[test]
    fn identifier_at_char_counts_characters_not_bytes() {
        let line = "größe = länge(x);";
        // `länge` starts at character 8 and byte 10.
        assert_eq!(line.find("länge"), Some(10));
        assert_eq!(
            identifier_at_char(line, 8).map(|i| i.name),
            Some("länge".into())
        );
        assert_eq!(
            identifier_at_char(line, 12).map(|i| i.name),
            Some("länge".into())
        );
        assert_eq!(
            identifier_at_char(line, 14).map(|i| i.name),
            Some("x".into())
        );
        assert_eq!(identifier_at_char(line, 13), None);
        assert_eq!(identifier_at_char(line, 400), None);
        assert_eq!(
            identifier_at_char("x = foo", 7).map(|i| i.name),
            Some("foo".into())
        );
    }

    #[test]
    fn line_of_counts_from_one_and_trims_line_endings() {
        let text = "one\r\ntwo\n\nfour\n";
        assert_eq!(line_of(text, 0), None);
        assert_eq!(line_of(text, 1), Some("one"));
        assert_eq!(line_of(text, 2), Some("two"));
        assert_eq!(line_of(text, 3), Some(""));
        assert_eq!(line_of(text, 4), Some("four"));
        assert_eq!(line_of(text, 5), None);
        assert_eq!(line_of("no newline", 1), Some("no newline"));
        assert_eq!(line_of("no newline", 2), None);
        assert_eq!(line_of("", 1), Some(""));
        assert_eq!(line_of("", 2), None);
    }

    #[test]
    fn the_same_occurrence_is_found_on_the_document_line() {
        // The display expanded the tab to spaces; the document has the tab.
        let shown = "    return area(a) + area(b);";
        let document = "\treturn area(a) + area(b);";
        let picked = identifiers(shown)
            .into_iter()
            .filter(|i| i.name == "area")
            .nth(1)
            .expect("second area");
        assert_eq!(picked.range.start, 21);
        assert_eq!(
            column_in_line(document, &picked.name, picked.occurrence),
            Some(18)
        );
        assert_eq!(column_in_line(document, "area", 0), Some(8));
    }

    #[test]
    fn a_missing_occurrence_falls_back_to_the_first() {
        assert_eq!(column_in_line("x = area(a);", "area", 3), Some(4));
        // A name that only matches as part of a longer one is not it.
        assert_eq!(column_in_line("x = total_area(a);", "area", 0), None);
        assert_eq!(column_in_line("x = total(a);", "area", 0), None);
        // Header names are found as text.
        assert_eq!(
            column_in_line("#include \"shape.h\"", "shape.h", 0),
            Some(10)
        );
    }

    #[test]
    fn locate_reports_why_it_failed() {
        let text = "int a;\n\tint b = a;\n";
        assert_eq!(locate(text, 2, "a", 0), Ok(9));
        assert_eq!(locate(text, 2, "b", 0), Ok(5));
        assert_eq!(locate(text, 2, "missing", 0), Err(LocateError::NotOnLine));
        assert_eq!(locate(text, 9, "a", 0), Err(LocateError::LineOutOfRange));
        assert_eq!(
            LocateError::NotOnLine.to_string(),
            "the file no longer matches the diff"
        );
    }
}
