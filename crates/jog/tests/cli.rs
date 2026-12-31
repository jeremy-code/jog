use assert_cmd::Command;
use predicates::prelude::*;

#[test]
#[expect(clippy::expect_used, reason = "test fixtures should not fail")]
fn prints_help() {
    let mut cmd = Command::cargo_bin("jog").expect("binary should build");
    cmd.arg("--help")
        .assert()
        .success()
        .stdout(predicate::str::contains("Single-binary static file code generator"));
}
