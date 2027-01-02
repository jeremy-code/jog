use std::fmt::Write as _;

use memchr::memmem::Finder;
use sha2::{Digest, Sha256};

/// Length of the hex checksum prefix embedded in `[[[end]]] (sum: ...)`.
const CHECKSUM_HEX_LEN: usize = 10;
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
    let (_, rest) = line.split_once(SUM_PREFIX)?;
    let (token, _) = rest.split_once(')')?;
    let token = token.trim();
    (!token.is_empty()).then_some(token)
}

/// Formats an `[[[end]]]` line (without its trailing newline) with an updated `(sum: <hash>)` token.
///
/// Inserts the token immediately after `end_marker` so closing comment delimiters
/// (such as `-->` or `*/`) remain intact.
#[must_use]
pub fn format_end_line(line_without_eol: &str, end_marker: &str, checksum: &str) -> String {
    // 1. Replace an existing "(sum: <old>)" token in place.
    if let Some((head, after_prefix)) = line_without_eol.split_once(SUM_PREFIX)
        && let Some((_, tail)) = after_prefix.split_once(')')
    {
        let mut output =
            String::with_capacity(head.len() + SUM_PREFIX.len() + checksum.len() + 1 + tail.len());
        output.push_str(head);
        output.push_str(SUM_PREFIX);
        output.push_str(checksum);
        output.push(')');
        output.push_str(tail);
        return output;
    }

    // 2. Insert " (sum: <checksum>)" after end_marker, or append at EOL.
    let (head, tail) = match line_without_eol.find(end_marker) {
        Some(pos) => line_without_eol.split_at(pos + end_marker.len()),
        None => (line_without_eol, ""),
    };

    let mut output =
        String::with_capacity(head.len() + 1 + SUM_PREFIX.len() + checksum.len() + 1 + tail.len());
    output.push_str(head);
    output.push(' ');
    output.push_str(SUM_PREFIX);
    output.push_str(checksum);
    output.push(')');
    output.push_str(tail);
    output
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
