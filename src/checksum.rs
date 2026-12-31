use sha2::{Digest, Sha256};

/// Length of the hex checksum prefix embedded in `[[[end]]] (sum: ...)`.
pub const CHECKSUM_HEX_LEN: usize = 10;

const SUM_PREFIX: &str = "(sum: ";

/// Computes a deterministic 10-hex-character SHA-256 checksum over `content`,
/// normalizing CRLF (`\r\n`) to LF (`\n`) so checksums remain stable across platforms.
#[must_use]
pub fn compute(content: &str) -> String {
    let mut hasher = Sha256::new();
    let bytes = content.as_bytes();
    let mut start = 0;
    let mut idx = 0;

    while idx + 1 < bytes.len() {
        if bytes[idx] == b'\r' && bytes[idx + 1] == b'\n' {
            hasher.update(&bytes[start..idx]);
            hasher.update(b"\n");
            idx += 2;
            start = idx;
        } else {
            idx += 1;
        }
    }
    hasher.update(&bytes[start..]);

    let digest = hasher.finalize();
    let mut hex = String::with_capacity(CHECKSUM_HEX_LEN);
    for byte in &digest[..CHECKSUM_HEX_LEN / 2] {
        use std::fmt::Write as _;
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
#[must_use]
pub fn format_end_line(line_without_eol: &str, checksum: &str) -> String {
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

    format!("{line_without_eol} (sum: {checksum})")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checksum_normalizes_crlf_and_lf() {
        let lf = "alpha\nbeta\n";
        let crlf = "alpha\r\nbeta\r\n";
        assert_eq!(compute(lf), compute(crlf));
        assert_eq!(compute(lf).len(), CHECKSUM_HEX_LEN);
    }

    #[test]
    fn parse_and_format_end_line() {
        let line = "// [[[end]]] (sum: deadbeef01)";
        assert_eq!(parse_from_end_line(line), Some("deadbeef01"));
        assert_eq!(
            format_end_line(line, "0123456789"),
            "// [[[end]]] (sum: 0123456789)"
        );
        assert_eq!(
            format_end_line("// [[[end]]]", "0123456789"),
            "// [[[end]]] (sum: 0123456789)"
        );
    }
}
