//! Port of `cogapp/whiteutils.py` for whitespace and comment-prefix normalization.

/// Returns the longest common leading whitespace prefix across all non-blank lines.
#[must_use]
pub fn common_whitespace_prefix<'a>(lines: &[&'a str]) -> &'a str {
    let mut prefix: Option<&'a str> = None;

    for &line in lines {
        if line.trim().is_empty() {
            continue;
        }
        let ws_len = line.bytes().take_while(|b| *b == b' ' || *b == b'\t').count();
        let ws = &line[..ws_len];

        prefix = Some(prefix.map_or(ws, |current| shared_prefix(current, ws)));
    }

    prefix.unwrap_or("")
}

/// Strips the common leading whitespace prefix from `text`, preserving line endings as `\n`.
#[must_use]
pub fn dedent(text: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let mut out = dedent_lines(&lines).join("\n");
    if text.ends_with('\n') && !lines.is_empty() {
        out.push('\n');
    }
    out
}

#[must_use]
pub fn dedent_lines<'a>(lines: &[&'a str]) -> Vec<&'a str> {
    let prefix = common_whitespace_prefix(lines);
    lines
        .iter()
        .map(
            |&line| {
                if line.trim().is_empty() { "" } else { line.strip_prefix(prefix).unwrap_or(line) }
            },
        )
        .collect()
}

/// Removes leading and trailing blank lines from `text`.
#[must_use]
pub fn trim_blank_lines(text: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let start = lines.iter().position(|line| !line.trim().is_empty()).unwrap_or(lines.len());
    let end = lines.iter().rposition(|line| !line.trim().is_empty()).map_or(start, |idx| idx + 1);

    if start >= end {
        return String::new();
    }

    let mut out = lines[start..end].join("\n");
    if text.ends_with('\n') {
        out.push('\n');
    }
    out
}

fn shared_prefix<'a>(a: &'a str, b: &str) -> &'a str {
    let common_bytes = a
        .char_indices()
        .zip(b.chars())
        .take_while(|((_, ca), cb)| ca == cb)
        .last()
        .map_or(0, |((idx, ch), _)| idx + ch.len_utf8());
    &a[..common_bytes]
}

#[cfg(test)]
mod tests {
    use super::{dedent, trim_blank_lines};

    #[test]
    fn dedents_uniform_indentation() {
        assert_eq!(dedent("    const x = 1;\n\n    jog.outl(x);"), "const x = 1;\n\njog.outl(x);");
        assert_eq!(dedent("    a\n    b\n"), "a\nb\n");
    }

    #[test]
    fn trims_surrounding_blank_lines() {
        assert_eq!(trim_blank_lines("\n   \nhello\nworld\n\n"), "hello\nworld\n");
    }
}
