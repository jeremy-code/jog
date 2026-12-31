use std::fs;

use assert_cmd::Command;
use predicates::prelude::*;
use tempfile::tempdir;

fn jog_cmd() -> Command {
    #[expect(clippy::expect_used, reason = "test binary should build")]
    Command::cargo_bin("jog").expect("binary should build")
}

#[test]
fn prints_help() {
    jog_cmd()
        .arg("--help")
        .assert()
        .success()
        .stdout(predicate::str::contains("Single-binary static file code generator"));
}

#[test]
fn stdin_to_stdout_implicit_and_dash() {
    let input = "\
<!-- [[[jog
for (const item of ['one', 'two']) {
  jog.outl(`- ${item}`);
}
]]] -->
stale
<!-- [[[end]]] -->
";
    let expected = "\
<!-- [[[jog
for (const item of ['one', 'two']) {
  jog.outl(`- ${item}`);
}
]]] -->
- one
- two
<!-- [[[end]]] -->
";

    jog_cmd().write_stdin(input).assert().success().stdout(expected);
    jog_cmd().arg("-").write_stdin(input).assert().success().stdout(expected);
}

#[test]
#[expect(clippy::expect_used, reason = "test fixtures should not fail")]
fn output_flag_writes_file() {
    let dir = tempdir().expect("create tempdir");
    let input_path = dir.path().join("in.md");
    let output_path = dir.path().join("out.md");

    fs::write(&input_path, "<!-- [[[jog jog.outl('hello'); ]]] -->\n<!-- [[[end]]] -->\n")
        .expect("write input");

    jog_cmd()
        .args(["-o", output_path.to_str().expect("utf8 path")])
        .arg(&input_path)
        .assert()
        .success()
        .stdout("");

    let rendered = fs::read_to_string(&output_path).expect("read output");
    assert_eq!(rendered, "<!-- [[[jog jog.outl('hello'); ]]] -->\nhello\n<!-- [[[end]]] -->\n");
}

#[test]
#[expect(clippy::expect_used, reason = "test fixtures should not fail")]
fn replace_in_place_and_check_drift() {
    let dir = tempdir().expect("create tempdir");
    let file_path = dir.path().join("doc.md");

    let initial = "\
<!-- [[[jog
jog.outl('generated');
]]] -->
old
<!-- [[[end]]] -->
";
    let expected = "\
<!-- [[[jog
jog.outl('generated');
]]] -->
generated
<!-- [[[end]]] -->
";

    fs::write(&file_path, initial).expect("write initial file");

    // --check should fail with exit code 5 and report drift without modifying the file.
    jog_cmd()
        .arg("--check")
        .arg(&file_path)
        .assert()
        .code(5)
        .stderr(predicate::str::contains("is out of date"));
    assert_eq!(fs::read_to_string(&file_path).expect("read unchanged"), initial);

    // -r should update the file in-place.
    jog_cmd().arg("-r").arg(&file_path).assert().success().stdout("");
    assert_eq!(fs::read_to_string(&file_path).expect("read updated"), expected);

    // --check should now succeed with exit code 0.
    jog_cmd().arg("--check").arg(&file_path).assert().success().stderr("");
}

#[test]
fn check_on_stdin_detects_drift_and_clean() {
    let stale = "<!-- [[[jog jog.outl('ok'); ]]] -->\nwrong\n<!-- [[[end]]] -->\n";
    let clean = "<!-- [[[jog jog.outl('ok'); ]]] -->\nok\n<!-- [[[end]]] -->\n";

    jog_cmd().arg("--check").write_stdin(stale).assert().code(5);
    jog_cmd().arg("--check").write_stdin(clean).assert().success();
}

#[test]
#[expect(clippy::expect_used, reason = "test fixtures should not fail")]
fn checksum_protects_against_manual_edits() {
    let dir = tempdir().expect("create tempdir");
    let file_path = dir.path().join("checked.md");

    let initial = "\
<!-- [[[jog
jog.outl('alpha');
]]] -->
<!-- [[[end]]] -->
";
    fs::write(&file_path, initial).expect("write initial");

    // First run with -r -c inserts generated output and embeds a (sum: ...) token.
    jog_cmd().args(["-r", "-c"]).arg(&file_path).assert().success();
    let after_first = fs::read_to_string(&file_path).expect("read after first run");
    assert!(after_first.contains("alpha\n"));
    assert!(after_first.contains("(sum: "));

    // Re-running with -r -c succeeds when untouched.
    jog_cmd().args(["-r", "-c"]).arg(&file_path).assert().success();

    // Manually tampering with the generated output triggers a checksum mismatch error.
    let tampered = after_first.replace("alpha\n", "manual edit\n");
    fs::write(&file_path, tampered).expect("write tampered");

    jog_cmd()
        .args(["-r", "-c"])
        .arg(&file_path)
        .assert()
        .failure()
        .stderr(predicate::str::contains("checksum mismatch"));
}

#[test]
fn delete_code_keeps_only_generated_output() {
    let input = "\
before
<!-- [[[jog
jog.outl('middle');
]]] -->
stale
<!-- [[[end]]] -->
after
";
    let expected = "before\nmiddle\nafter\n";

    jog_cmd().arg("-d").write_stdin(input).assert().success().stdout(expected);
}

#[test]
fn defines_cli_globals_and_rejects_malformed() {
    let input = "\
<!-- [[[jog
jog.outl(`${ENV}:${VERSION}`);
]]] -->
<!-- [[[end]]] -->
";

    jog_cmd()
        .args(["-D", "ENV=prod", "-D", "VERSION=1.2.3"])
        .write_stdin(input)
        .assert()
        .success()
        .stdout(predicate::str::contains("prod:1.2.3\n"));

    jog_cmd()
        .args(["-D", "MISSING_EQUALS"])
        .write_stdin(input)
        .assert()
        .failure()
        .stderr(predicate::str::contains("-D expects NAME=VAL"));
}

#[test]
#[expect(clippy::expect_used, reason = "stdout should be valid utf8")]
fn prologue_runs_once_and_shares_scope_across_blocks() {
    let input = "\
<!-- [[[jog
jog.outl(bullet('first'));
]]] -->
<!-- [[[end]]] -->
between
<!-- [[[jog
jog.outl(bullet('second'));
]]] -->
<!-- [[[end]]] -->
";

    let output = jog_cmd()
        .args(["-p", "let n = 0; function bullet(s) { return `${++n}. ${s}`; }"])
        .write_stdin(input)
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();

    let rendered = String::from_utf8(output).expect("valid utf8");
    assert!(rendered.contains("1. first\n"));
    assert!(rendered.contains("2. second\n"));
}

#[test]
fn custom_markers_override_defaults() {
    let input = "\
<<<gen
jog.outl('custom');
===
old
<<<done>>>
";
    let expected = "\
<<<gen
jog.outl('custom');
===
custom
<<<done>>>
";

    jog_cmd()
        .args(["--markers", "<<<gen === <<<done>>>"])
        .write_stdin(input)
        .assert()
        .success()
        .stdout(expected);
}
