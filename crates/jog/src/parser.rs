use memchr::memmem::Finder;

use crate::checksum;
use crate::engine::JsEngine;
use crate::error::{JogError, Result};
use crate::options::JogOptions;
use crate::whitespace;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum State {
    Outside,
    InCode,
    InOutput,
}

/// Processes `input` through the `jog` marker state machine.
///
/// `engine_factory` is invoked lazily only when the first generator marker is found,
/// allowing untouched files to skip JS runtime initialization completely.
///
/// # Errors
/// Returns parse, checksum, or JavaScript evaluation errors with file and line context.
#[expect(clippy::too_many_lines, reason = "3-state marker parser reads best inline")]
pub fn process_str<E, F>(
    input: &str,
    filename: &str,
    options: &JogOptions,
    mut engine_factory: F,
) -> Result<String>
where
    E: JsEngine,
    F: FnMut() -> Result<E>,
{
    // Fast-path byte scan: skip files containing no start marker without initializing Boa.
    let start_finder = Finder::new(options.markers.start.as_bytes());
    if start_finder.find(input.as_bytes()).is_none() {
        return Ok(input.to_owned());
    }

    let line_ending = detect_line_ending(input);
    let mut output = String::with_capacity(input.len());
    let mut state = State::Outside;
    let mut engine: Option<E> = None;

    let mut code_start_line: usize = 0;
    let mut code_lines: Vec<&str> = Vec::new();
    let mut previous_output = String::new();

    for (idx, raw_line) in input.split_inclusive('\n').enumerate() {
        let line_no = idx + 1;
        let (line_body, eol) = split_eol(raw_line);

        match state {
            State::Outside => {
                if let Some(start_pos) = line_body.find(&options.markers.start) {
                    code_start_line = line_no;
                    code_lines.clear();
                    previous_output.clear();

                    if !options.delete_code {
                        output.push_str(raw_line);
                    }

                    let after_start = start_pos + options.markers.start.len();
                    if let Some(rel_end) = line_body[after_start..].find(&options.markers.end_code)
                    {
                        let inline_code = &line_body[after_start..after_start + rel_end];
                        code_lines.push(inline_code);
                        state = State::InOutput;
                    } else {
                        state = State::InCode;
                    }
                } else {
                    output.push_str(raw_line);
                }
            }
            State::InCode => {
                if line_body.contains(&options.markers.start)
                    || line_body.contains(&options.markers.end_out)
                {
                    return Err(JogError::Parse {
                        file: filename.to_owned(),
                        line: line_no,
                        message: "unexpected marker inside generator code block".to_owned(),
                    });
                }

                if !options.delete_code {
                    output.push_str(raw_line);
                }

                if line_body.contains(&options.markers.end_code) {
                    previous_output.clear();
                    state = State::InOutput;
                } else {
                    code_lines.push(line_body);
                }
            }
            State::InOutput => {
                if line_body.contains(&options.markers.end_out) {
                    if options.checksum
                        && let Some(expected) = checksum::parse_from_end_line(line_body)
                    {
                        let actual = checksum::compute(&previous_output);
                        if actual != expected {
                            return Err(JogError::ChecksumMismatch {
                                file: filename.to_owned(),
                                line: line_no,
                                expected: expected.to_owned(),
                                actual,
                            });
                        }
                    }

                    let eng = if let Some(existing) = engine.as_mut() {
                        existing
                    } else {
                        let mut created = engine_factory()?;
                        for (key, val) in &options.globals {
                            created.set_global_string(key, val)?;
                        }
                        if let Some(ref prologue) = options.prologue {
                            created.eval(prologue, "<prologue>", 1)?;
                            let _ = created.take_output();
                        }
                        engine.insert(created)
                    };

                    let normalized_code = normalize_code_lines(&code_lines);
                    eng.set_previous(&previous_output);
                    eng.eval(&normalized_code, filename, code_start_line)?;

                    let generated = apply_line_ending(&eng.take_output(), line_ending);
                    output.push_str(&generated);

                    if !options.delete_code {
                        if options.checksum {
                            let new_sum = checksum::compute(&generated);
                            output.push_str(&checksum::format_end_line(line_body, &new_sum));
                            output.push_str(eol);
                        } else {
                            output.push_str(raw_line);
                        }
                    }

                    code_lines.clear();
                    previous_output.clear();
                    state = State::Outside;
                } else {
                    previous_output.push_str(raw_line);
                }
            }
        }
    }

    match state {
        State::Outside => Ok(output),
        State::InCode => Err(JogError::Parse {
            file: filename.to_owned(),
            line: code_start_line,
            message: format!(
                "unterminated generator block (missing `{}`)",
                options.markers.end_code
            ),
        }),
        State::InOutput => Err(JogError::Parse {
            file: filename.to_owned(),
            line: code_start_line,
            message: format!("unterminated output block (missing `{}`)", options.markers.end_out),
        }),
    }
}

fn normalize_code_lines(lines: &[&str]) -> String {
    let prefix = whitespace::common_whitespace_prefix(lines);
    let mut out = String::new();
    for (idx, &line) in lines.iter().enumerate() {
        if idx > 0 {
            out.push('\n');
        }
        if line.trim().is_empty() {
            continue;
        }
        out.push_str(line.strip_prefix(prefix).unwrap_or(line));
    }
    out
}

fn detect_line_ending(input: &str) -> &'static str {
    if input.contains("\r\n") { "\r\n" } else { "\n" }
}

fn split_eol(line: &str) -> (&str, &str) {
    line.strip_suffix("\r\n").map_or_else(
        || line.strip_suffix('\n').map_or((line, ""), |body| (body, "\n")),
        |body| (body, "\r\n"),
    )
}

fn apply_line_ending(text: &str, eol: &str) -> String {
    if eol == "\n" {
        return text.to_owned();
    }
    text.replace("\r\n", "\n").replace('\n', eol)
}

#[cfg(test)]
mod tests {
    use super::process_str;
    use crate::engine::JsEngine;
    use crate::error::Result;
    use crate::options::JogOptions;

    struct MockEngine {
        next_output: String,
        eval_count: usize,
    }

    impl JsEngine for MockEngine {
        fn set_global_string(&mut self, _name: &str, _value: &str) -> Result<()> {
            Ok(())
        }

        fn set_previous(&mut self, _previous: &str) {}

        fn eval(&mut self, _code: &str, _filename: &str, _line_offset: usize) -> Result<()> {
            self.eval_count += 1;
            Ok(())
        }

        fn take_output(&mut self) -> String {
            self.next_output.clone()
        }
    }

    #[test]
    #[expect(clippy::expect_used, reason = "test fixtures should not fail")]
    fn fast_path_skips_files_without_markers() {
        let mut called = false;
        let opts = JogOptions::default();
        let input = "plain text\nno markers here\n";

        let result = process_str(input, "plain.txt", &opts, || {
            called = true;
            Ok(MockEngine { next_output: String::new(), eval_count: 0 })
        })
        .expect("fast path should succeed");

        assert!(!called);
        assert_eq!(result, input);
    }

    #[test]
    #[expect(clippy::expect_used, reason = "test fixtures should not fail")]
    fn replaces_output_between_markers() {
        let opts = JogOptions::default();
        let input = "// [[[jog\n// jog.outl('new');\n// ]]]\nold\n// [[[end]]]\n";

        let result = process_str(input, "demo.rs", &opts, || {
            Ok(MockEngine { next_output: "new\n".to_owned(), eval_count: 0 })
        })
        .expect("block processing should succeed");

        assert_eq!(result, "// [[[jog\n// jog.outl('new');\n// ]]]\nnew\n// [[[end]]]\n");
    }
}
