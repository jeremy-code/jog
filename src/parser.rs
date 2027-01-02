use std::borrow::Cow;

use memchr::memmem::Finder;

use crate::{
    checksum,
    engine::JsEngine,
    error::{JogError, Result},
    options::JogOptions,
    whitespace::dedent_lines,
};

#[derive(Debug)]
struct CodeBlock<'a> {
    start_line: usize,
    code_start_line: usize,
    comment_leader: &'a str,
    code_lines: Vec<&'a str>,
}

#[derive(Debug)]
enum State<'a> {
    Outside,
    InCode(CodeBlock<'a>),
    InOutput { code: CodeBlock<'a>, previous_output: String },
}

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
enum LineEnding {
    #[default]
    Lf,
    Crlf,
}

impl LineEnding {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Lf => "\n",
            Self::Crlf => "\r\n",
        }
    }
}

/// Processes `input` through the `jog` marker state machine.
///
/// `engine_factory` is invoked lazily only when the first generator marker is found,
/// allowing untouched files to skip JS runtime initialization completely.
///
/// # Errors
/// Returns parse, checksum, or JavaScript evaluation errors with file and line context.
#[expect(clippy::too_many_lines, reason = "3-state marker parser reads best inline")]
pub fn process_str<'a, E, F>(
    input: &'a str,
    filename: &str,
    options: &JogOptions,
    mut engine_factory: F,
) -> Result<Cow<'a, str>>
where
    E: JsEngine,
    F: FnMut() -> Result<E>,
{
    // Fast-path byte scan: skip files containing no start marker without initializing Boa.
    let markers = &options.markers;
    if Finder::new(markers.start.as_bytes()).find(input.as_bytes()).is_none() {
        return Ok(Cow::Borrowed(input));
    }

    let line_ending = detect_line_ending(input);
    let mut output = String::with_capacity(input.len());
    let mut state = State::Outside;
    let mut engine = None;

    for (idx, raw_line) in input.split_inclusive('\n').enumerate() {
        let line_no = idx + 1;
        let (line_body, eol) = split_eol(raw_line);

        state = match state {
            State::Outside => {
                if let Some(start_pos) = line_body.find(&markers.start) {
                    if !options.delete_code {
                        output.push_str(raw_line);
                    }

                    let comment_leader = line_body[..start_pos].trim();
                    let after_start = start_pos + markers.start.len();

                    if let Some(rel_end) = line_body[after_start..].find(&markers.end_code) {
                        let inline_code = &line_body[after_start..after_start + rel_end];
                        State::InOutput {
                            code: CodeBlock {
                                start_line: line_no,
                                code_start_line: line_no,
                                comment_leader,
                                code_lines: vec![inline_code],
                            },
                            previous_output: String::new(),
                        }
                    } else {
                        State::InCode(CodeBlock {
                            start_line: line_no,
                            code_start_line: line_no + 1,
                            comment_leader,
                            code_lines: Vec::new(),
                        })
                    }
                } else {
                    output.push_str(raw_line);
                    State::Outside
                }
            }
            State::InCode(mut block) => {
                if line_body.contains(&markers.start) || line_body.contains(&markers.end_out) {
                    return Err(JogError::Parse {
                        file: filename.to_owned(),
                        line: line_no,
                        message: "unexpected marker inside generator code block".to_owned(),
                    });
                }

                if !options.delete_code {
                    output.push_str(raw_line);
                }

                if line_body.contains(&markers.end_code) {
                    State::InOutput { code: block, previous_output: String::new() }
                } else {
                    block.code_lines.push(line_body);
                    State::InCode(block)
                }
            }
            State::InOutput { code, mut previous_output } => {
                if line_body.contains(&markers.end_out) {
                    if options.checksum {
                        match checksum::parse_from_end_line(line_body) {
                            Some(expected) => {
                                let actual = checksum::compute_hash(&previous_output);
                                if actual != expected {
                                    return Err(JogError::ChecksumMismatch {
                                        file: filename.to_owned(),
                                        line: line_no,
                                        expected: expected.to_owned(),
                                        actual,
                                    });
                                }
                            }
                            None if !previous_output.is_empty() => {
                                return Err(JogError::ChecksumMissing {
                                    file: filename.to_owned(),
                                    line: line_no,
                                });
                            }
                            None => {}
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

                    let normalized_code =
                        normalize_code_lines(&code.code_lines, code.comment_leader);
                    eng.set_previous(&previous_output);
                    eng.eval(&normalized_code, filename, code.code_start_line)?;

                    let mut generated = set_line_ending(&eng.take_output(), line_ending);
                    if !options.delete_code && !generated.is_empty() && !generated.ends_with('\n') {
                        generated.push_str(line_ending.as_str());
                    }
                    output.push_str(&generated);

                    if !options.delete_code {
                        if options.checksum {
                            let new_sum = checksum::compute_hash(&generated);
                            output.push_str(&checksum::format_end_line(
                                line_body,
                                &markers.end_out,
                                &new_sum,
                            ));
                            if let Some(eol) = eol {
                                output.push_str(eol.as_str());
                            }
                        } else {
                            output.push_str(raw_line);
                        }
                    }

                    State::Outside
                } else if line_body.contains(&markers.start)
                    || line_body.contains(&markers.end_code)
                {
                    return Err(JogError::Parse {
                        file: filename.to_owned(),
                        line: line_no,
                        message: format!(
                            "unexpected marker inside output block (missing `{}`)",
                            markers.end_out
                        ),
                    });
                } else {
                    previous_output.push_str(raw_line);
                    State::InOutput { code, previous_output }
                }
            }
        };
    }

    match state {
        State::Outside => Ok(Cow::Owned(output)),
        State::InCode(block) => Err(JogError::Parse {
            file: filename.to_owned(),
            line: block.start_line,
            message: format!("unterminated generator block (missing `{}`)", markers.end_code),
        }),
        State::InOutput { code, .. } => Err(JogError::Parse {
            file: filename.to_owned(),
            line: code.start_line,
            message: format!("unterminated output block (missing `{}`)", markers.end_out),
        }),
    }
}

fn normalize_code_lines(lines: &[&str], comment_leader: &str) -> String {
    let mut stripped = dedent_lines(lines);

    // If the opening marker was preceded by a comment leader (e.g. `//`, `#`, `--`, or `/*` -> `*`)
    // and every non-blank code line starts with that leader, strip it and re-dedent.
    let candidate = if comment_leader == "/*" { "*" } else { comment_leader };
    let mut non_empty = stripped.iter().filter(|l| !l.is_empty());
    let has_leader = !candidate.is_empty()
        && non_empty.clone().next().is_some()
        && non_empty.all(|l| l.starts_with(candidate));

    if has_leader {
        for line in &mut stripped {
            if let Some(rest) = line.strip_prefix(candidate) {
                *line = rest;
            }
        }
        stripped = dedent_lines(&stripped);
    }

    let mut out = String::new();
    for (idx, &line) in stripped.iter().enumerate() {
        if idx > 0 {
            out.push('\n');
        }
        if !line.trim().is_empty() {
            out.push_str(line);
        }
    }
    out
}

fn detect_line_ending(input: &str) -> LineEnding {
    let bytes = input.as_bytes();
    match memchr::memchr(b'\n', bytes) {
        Some(pos) if pos > 0 && bytes[pos - 1] == b'\r' => LineEnding::Crlf,
        _ => LineEnding::Lf,
    }
}

fn split_eol(line: &str) -> (&str, Option<LineEnding>) {
    line.strip_suffix("\r\n").map_or_else(
        || line.strip_suffix('\n').map_or((line, None), |body| (body, Some(LineEnding::Lf))),
        |body| (body, Some(LineEnding::Crlf)),
    )
}

fn set_line_ending(text: &str, line_ending: LineEnding) -> String {
    match line_ending {
        LineEnding::Lf => text.to_owned(),
        LineEnding::Crlf => text.replace("\r\n", "\n").replace('\n', "\r\n"),
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::process_str;
    use crate::{
        engine::{JsEngine, boa::BoaEngine},
        error::{JogError, Result},
        host_api::HostContext,
        options::JogOptions,
    };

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

    fn boa_for(file: &str) -> Result<BoaEngine> {
        BoaEngine::new(HostContext::new(file, file, PathBuf::from("."), None))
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
        assert!(matches!(result, std::borrow::Cow::Borrowed(_)));
        assert_eq!(result, input);
    }

    #[test]
    #[expect(clippy::expect_used, reason = "test fixtures should not fail")]
    fn replaces_output_between_markers() {
        let opts = JogOptions::default();
        let input = "// [[[jog\n// jog.outl('new');\n// ]]]\nold\n// [[[end]]]\n";

        let result = process_str(input, "demo.rs", &opts, || boa_for("demo.rs"))
            .expect("block processing should succeed");

        assert_eq!(result, "// [[[jog\n// jog.outl('new');\n// ]]]\nnew\n// [[[end]]]\n");
    }

    #[test]
    #[expect(clippy::expect_used, reason = "test fixtures should not fail")]
    fn strips_hash_and_block_comment_prefixes() {
        let opts = JogOptions::default();

        let py_input = "\
# [[[jog
# for (const k of ['a', 'b']) {
#   jog.outl(`${k} = 1`);
# }
# ]]]
# [[[end]]]
";
        let py_out = process_str(py_input, "gen.py", &opts, || boa_for("gen.py"))
            .expect("python comment block should succeed");
        assert!(py_out.contains("a = 1\nb = 1\n# [[[end]]]\n"));

        let c_input = "\
/* [[[jog
 * jog.outl('int x = 42;');
 * ]]] */
/* [[[end]]] */
";
        let c_out = process_str(c_input, "gen.c", &opts, || boa_for("gen.c"))
            .expect("C block comment should succeed");
        assert!(c_out.contains("int x = 42;\n/* [[[end]]] */\n"));
    }

    #[test]
    #[expect(clippy::expect_used, reason = "test fixtures should not fail")]
    fn checksum_stays_inside_html_comment() {
        let opts = JogOptions { checksum: true, ..JogOptions::default() };
        let input = "<!-- [[[jog\njog.outl('ok');\n]]] -->\n<!-- [[[end]]] -->\n";

        let output = process_str(input, "README.md", &opts, || boa_for("README.md"))
            .expect("checksummed html comment should succeed");

        assert!(output.contains("ok\n<!-- [[[end]]] (sum: "));
        assert!(output.ends_with(") -->\n"));

        // Running a second time with the generated checksum should verify cleanly.
        let second = process_str(&output, "README.md", &opts, || boa_for("README.md"))
            .expect("re-running with valid checksum should succeed");
        assert_eq!(second, output);
    }

    #[test]
    #[expect(clippy::expect_used, reason = "test expects UserError with accurate line number")]
    fn multiline_block_reports_first_code_line() {
        let opts = JogOptions::default();
        let input = "header\n// [[[jog\n// jog.error('bad');\n// ]]]\n// [[[end]]]\n";

        let err = process_str(input, "demo.rs", &opts, || boa_for("demo.rs"))
            .expect_err("jog.error should fail");
        match err {
            JogError::UserError { line, message, .. } => {
                assert_eq!(line, 3);
                assert_eq!(message, "bad");
            }
            other => panic!("expected UserError, got {other:?}"),
        }
    }

    #[test]
    #[expect(clippy::expect_used, reason = "test fixtures should not fail")]
    fn non_newline_out_terminates_before_end_marker() {
        let opts = JogOptions { checksum: true, ..JogOptions::default() };
        let input = "// [[[jog\n// jog.out('no trailing newline');\n// ]]]\n// [[[end]]]\n";

        let first = process_str(input, "demo.rs", &opts, || boa_for("demo.rs"))
            .expect("first run should succeed");
        assert!(first.contains("no trailing newline\n// [[[end]]] (sum: "));

        // Second run must verify the checksum and remain idempotent.
        let second = process_str(&first, "demo.rs", &opts, || boa_for("demo.rs"))
            .expect("second run should verify checksum cleanly");
        assert_eq!(second, first);
    }

    #[test]
    #[expect(clippy::expect_used, reason = "test asserts ChecksumMissing error")]
    fn checksum_rejects_missing_sum_on_non_empty_output() {
        let opts = JogOptions { checksum: true, ..JogOptions::default() };
        let input = "<!-- [[[jog
jog.outl('ok');
]]] -->
existing output
<!-- [[[end]]] -->
";

        let err = process_str(input, "README.md", &opts, || boa_for("README.md"))
            .expect_err("missing checksum on non-empty output should fail");
        assert!(
            matches!(err, JogError::ChecksumMissing { line: 5, .. }),
            "expected ChecksumMissing at line 5, got {err:?}"
        );
    }

    #[test]
    #[expect(clippy::expect_used, reason = "test asserts Parse error on nested marker")]
    fn unterminated_output_rejects_nested_markers() {
        let opts = JogOptions::default();
        let input = "// [[[jog
// jog.outl('first');
// ]]]
old output
// [[[jog
// jog.outl('second');
// ]]]
// [[[end]]]
";

        let err = process_str(input, "demo.rs", &opts, || boa_for("demo.rs"))
            .expect_err("missing [[[end]]] before next block should fail");
        assert!(
            matches!(err, JogError::Parse { line: 5, .. }),
            "expected Parse error at line 5, got {err:?}"
        );
    }

    #[test]
    #[expect(clippy::expect_used, reason = "test fixtures should not fail")]
    fn crlf_round_trip_with_checksum() {
        let opts = JogOptions { checksum: true, ..JogOptions::default() };
        let input = "// [[[jog
// jog.outl('a');
// jog.outl('b');
// ]]]
// [[[end]]]
";

        let first = process_str(input, "demo.rs", &opts, || boa_for("demo.rs"))
            .expect("first CRLF run should succeed");
        assert!(first.contains(
            "a
b
// [[[end]]] (sum: "
        ));
        assert!(first.ends_with(
            ")
"
        ));

        let second = process_str(&first, "demo.rs", &opts, || boa_for("demo.rs"))
            .expect("second CRLF run should verify checksum cleanly");
        assert_eq!(second, first);
    }
}
