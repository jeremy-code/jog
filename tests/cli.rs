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

#[test]
#[expect(clippy::expect_used, reason = "test fixtures should not fail")]
fn recursive_directory_scan_respects_gitignore_and_skips_binaries() {
    let dir = tempdir().expect("create tempdir");

    // Create a `.git` directory so `ignore` recognizes `.gitignore` rules.
    fs::create_dir(dir.path().join(".git")).expect("create .git dir");
    fs::write(dir.path().join(".gitignore"), "ignored.md\nignored_dir/\n")
        .expect("write .gitignore");

    let nested = dir.path().join("sub/nested");
    fs::create_dir_all(&nested).expect("create nested dir");
    let ignored_dir = dir.path().join("ignored_dir");
    fs::create_dir(&ignored_dir).expect("create ignored dir");

    let tracked = nested.join("tracked.md");
    let ignored_file = dir.path().join("ignored.md");
    let ignored_nested = ignored_dir.join("skip.md");
    let binary_file = dir.path().join("asset.bin");
    let plain_file = dir.path().join("plain.txt");

    let stale = "<!-- [[[jog jog.outl('fresh'); ]]] -->\nstale\n<!-- [[[end]]] -->\n";
    let fresh = "<!-- [[[jog jog.outl('fresh'); ]]] -->\nfresh\n<!-- [[[end]]] -->\n";

    fs::write(&tracked, stale).expect("write tracked");
    fs::write(&ignored_file, stale).expect("write ignored file");
    fs::write(&ignored_nested, stale).expect("write ignored nested");
    fs::write(&binary_file, [0x00, 0xff, 0xfe, 0x80]).expect("write binary");
    fs::write(&plain_file, "no markers here\n").expect("write plain");

    // --check reports only the tracked file and ignores binary/gitignored files.
    jog_cmd()
        .arg("--check")
        .arg(dir.path())
        .assert()
        .code(5)
        .stderr(predicate::str::contains("tracked.md"))
        .stderr(predicate::str::contains("ignored.md").not())
        .stderr(predicate::str::contains("skip.md").not());

    // -r updates only the tracked file; ignored and binary files remain untouched.
    jog_cmd().arg("-r").arg(dir.path()).assert().success();
    assert_eq!(fs::read_to_string(&tracked).expect("read tracked"), fresh);
    assert_eq!(fs::read_to_string(&ignored_file).expect("read ignored"), stale);
    assert_eq!(fs::read_to_string(&ignored_nested).expect("read ignored nested"), stale);
    assert_eq!(fs::read(&binary_file).expect("read binary"), vec![0x00, 0xff, 0xfe, 0x80]);

    // --check now passes cleanly.
    jog_cmd().arg("--check").arg(dir.path()).assert().success();
}

#[test]
#[expect(clippy::expect_used, reason = "test fixtures should not fail")]
fn recursive_scan_hidden_and_no_ignore_flags() {
    let dir = tempdir().expect("create tempdir");

    fs::create_dir(dir.path().join(".git")).expect("create .git dir");
    fs::write(dir.path().join(".gitignore"), "ignored.md\n").expect("write .gitignore");

    let hidden_dir = dir.path().join(".github");
    fs::create_dir(&hidden_dir).expect("create .github dir");

    let hidden_file = hidden_dir.join("workflow.yml");
    let git_internal = dir.path().join(".git/config");
    let ignored_file = dir.path().join("ignored.md");

    let stale = "# [[[jog jog.outl('ok'); ]]]\nstale\n# [[[end]]]\n";
    let fresh = "# [[[jog jog.outl('ok'); ]]]\nok\n# [[[end]]]\n";

    fs::write(&hidden_file, stale).expect("write hidden file");
    fs::write(&git_internal, stale).expect("write .git/config");
    fs::write(&ignored_file, stale).expect("write ignored file");

    // Default scan skips both hidden and gitignored files.
    jog_cmd().arg("--check").arg(dir.path()).assert().success();

    // --hidden picks up `.github/workflow.yml` while still skipping `.git/config`.
    jog_cmd().args(["-r", "--hidden"]).arg(dir.path()).assert().success();
    assert_eq!(fs::read_to_string(&hidden_file).expect("read hidden"), fresh);
    assert_eq!(fs::read_to_string(&git_internal).expect("read .git/config"), stale);
    assert_eq!(fs::read_to_string(&ignored_file).expect("read ignored"), stale);

    // --no-ignore picks up `ignored.md`.
    jog_cmd().args(["-r", "--no-ignore"]).arg(dir.path()).assert().success();
    assert_eq!(fs::read_to_string(&ignored_file).expect("read ignored after"), fresh);
}

#[test]
#[expect(clippy::expect_used, reason = "test fixtures should not fail")]
fn recursive_scan_deduplicates_inputs_and_rejects_output_flag() {
    let dir = tempdir().expect("create tempdir");
    let file_path = dir.path().join("a.md");
    fs::write(&file_path, "<!-- [[[jog jog.outl('hi'); ]]] -->\n<!-- [[[end]]] -->\n")
        .expect("write file");

    // Passing both the directory and a file inside it only emits stdout once.
    jog_cmd()
        .arg(dir.path())
        .arg(&file_path)
        .assert()
        .success()
        .stdout("<!-- [[[jog jog.outl('hi'); ]]] -->\nhi\n<!-- [[[end]]] -->\n");

    // -o/--output rejects directory inputs.
    let out_path = dir.path().join("out.md");
    jog_cmd()
        .args(["-o", out_path.to_str().expect("utf8 path")])
        .arg(dir.path())
        .assert()
        .failure()
        .stderr(predicate::str::contains("cannot be used with directory inputs"));
}

#[test]
#[expect(clippy::expect_used, reason = "test fixtures should not fail")]
fn out_file_reflects_stdout_output_flag_replace_and_check() {
    let dir = tempdir().expect("create tempdir");
    let in_path = dir.path().join("in.md");
    let out_path = dir.path().join("out.md");

    let tpl = "<!-- [[[jog jog.outl(jog.outFile); ]]] -->\n<!-- [[[end]]] -->\n";
    fs::write(&in_path, tpl).expect("write input");

    // Default stdout mode reports <stdout>.
    jog_cmd().arg(&in_path).assert().success().stdout(predicate::str::contains("<stdout>\n"));

    // -o mode reports the output file path (both for file input and stdin).
    let out_str = out_path.to_str().expect("utf8 out path");
    jog_cmd().args(["-o", out_str]).arg(&in_path).assert().success();
    assert!(fs::read_to_string(&out_path).expect("read out").contains(out_str));

    jog_cmd().args(["-o", out_str]).write_stdin(tpl).assert().success();
    assert!(fs::read_to_string(&out_path).expect("read stdin out").contains(out_str));

    // -r writes the in-place path, and --check agrees with it without false drift.
    let in_str = in_path.to_str().expect("utf8 in path");
    jog_cmd().arg("-r").arg(&in_path).assert().success();
    assert!(fs::read_to_string(&in_path).expect("read replaced").contains(in_str));
    jog_cmd().arg("--check").arg(&in_path).assert().success();
}

#[test]
fn check_conflicts_with_replace_and_output() {
    jog_cmd().args(["--check", "-r", "a.md"]).assert().failure();
    jog_cmd().args(["--check", "-o", "out.md", "a.md"]).assert().failure();
}

#[cfg(unix)]
#[test]
#[expect(clippy::expect_used, reason = "test fixtures should not fail")]
fn replace_preserves_unix_permissions() {
    use std::os::unix::fs::PermissionsExt as _;

    let dir = tempdir().expect("create tempdir");
    let script = dir.path().join("gen.sh");
    fs::write(&script, "#!/bin/sh\n# [[[jog jog.outl('echo hi'); ]]]\n# [[[end]]]\n")
        .expect("write script");
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).expect("chmod +x");

    jog_cmd().arg("-r").arg(&script).assert().success();

    let mode = fs::metadata(&script).expect("read metadata").permissions().mode() & 0o777;
    assert_eq!(mode, 0o755);
}
