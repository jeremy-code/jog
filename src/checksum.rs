use std::fmt::Write as _;

use memchr::memmem::Finder;
use sha2::{Digest, Sha256};

/// Length of the hex checksum prefix embedded in `[[[end]]] (sum: ...)`.
pub const CHECKSUM_HEX_LEN: usize = 10;

const SUM_PREFIX: &str = "(sum: ";

/// Computes a deterministic 10-hex-character SHA-256 checksum over `content`,
/// normalizing CRLF (`\r\n`) to LF (`\n`) so checksums remain stable across platforms.
#[must_use]
pub fn compute_hash(content: &str) -> String {
    let mut hasher = Sha256::new();
    let bytes = content.as_bytes();
    let finder = Finder::new(b"\r\n");
    let mut start = 0;

    while let Some(rel) = finder.find(&bytes[start..]) {
        let crlf_pos = start + rel;
        hasher.update(&bytes[start..crlf_pos]);
        hasher.update(b"\n");
        start = crlf_pos + 2;
    }
    hasher.update(&bytes[start..]);

    let digest = hasher.finalize();
    let mut hex = String::with_capacity(CHECKSUM_HEX_LEN);
    for &byte in &digest[..CHECKSUM_HEX_LEN / 2] {
        let _ = write!(&mut hex, "{byte:02x}");
    }
    hex
}

/// Extracts an existing checksum token from an `[[[end]]]` line, if present.
#[must_use]
pub fn parse_from_end_line(line: &str) -> Option<&str> {
    let start = line.find(SUM_PREFIX)? + SUM_PREFIX.len();
    let rest = &line[start..];
    let end = rest.find(')')?;
    let token = rest[..end].trim();
    if token.is_empty() {
        return None;
    }
    Some(token)
}

/// Formats an `[[[end]]]` line (without its trailing newline) with an updated `(sum: <hash>)` token.
///
/// Inserts the token immediately after `end_marker` so closing comment delimiters
/// (such as `-->` or `*/`) remain intact.
#[must_use]
pub fn format_end_line(line_without_eol: &str, end_marker: &str, checksum: &str) -> String {
    if let Some(start) = line_without_eol.find(SUM_PREFIX)
        && let Some(rel_end) = line_without_eol[start + SUM_PREFIX.len()..].find(')')
    {
        let token_start = start + SUM_PREFIX.len();
        let token_end = token_start + rel_end;
        let mut out = String::with_capacity(line_without_eol.len() + CHECKSUM_HEX_LEN);
        out.push_str(&line_without_eol[..token_start]);
        out.push_str(checksum);
        out.push_str(&line_without_eol[token_end..]);
        return out;
    }

    if let Some(marker_pos) = line_without_eol.find(end_marker) {
        let insert_at = marker_pos + end_marker.len();
        let mut out =
            String::with_capacity(line_without_eol.len() + SUM_PREFIX.len() + CHECKSUM_HEX_LEN + 2);
        out.push_str(&line_without_eol[..insert_at]);
        out.push_str(" (sum: ");
        out.push_str(checksum);
        out.push(')');
        out.push_str(&line_without_eol[insert_at..]);
        return out;
    }

    format!("{line_without_eol} (sum: {checksum})")
}

#[cfg(test)]
mod tests {
    use super::{CHECKSUM_HEX_LEN, compute_hash, format_end_line, parse_from_end_line};

    #[test]
    fn checksum_normalizes_crlf_and_lf() {
        let lf = "alpha\nbeta\n";
        let crlf = "alpha\r\nbeta\r\n";
        assert_eq!(compute_hash(lf), compute_hash(crlf));
        assert_eq!(compute_hash(lf).len(), CHECKSUM_HEX_LEN);
    }

    #[test]
    fn parse_and_format_end_line() {
        let line = "// [[[end]]] (sum: deadbeef01)";
        assert_eq!(parse_from_end_line(line), Some("deadbeef01"));
        assert_eq!(
            format_end_line(line, "[[[end]]]", "0123456789"),
            "// [[[end]]] (sum: 0123456789)"
        );
        assert_eq!(
            format_end_line("// [[[end]]]", "[[[end]]]", "0123456789"),
            "// [[[end]]] (sum: 0123456789)"
        );
        assert_eq!(
            format_end_line("<!-- [[[end]]] -->", "[[[end]]]", "0123456789"),
            "<!-- [[[end]]] (sum: 0123456789) -->"
        );
        assert_eq!(
            format_end_line("<!-- [[[end]]] (sum: deadbeef01) -->", "[[[end]]]", "0123456789"),
            "<!-- [[[end]]] (sum: 0123456789) -->"
        );
        assert_eq!(
            format_end_line("/* [[[end]]] */", "[[[end]]]", "0123456789"),
            "/* [[[end]]] (sum: 0123456789) */"
        );
    }
}
