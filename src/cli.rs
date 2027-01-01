use std::path::PathBuf;

use clap::Parser;

/// Single-binary static file code generator powered by Boa JavaScript.
#[derive(Debug, Parser)]
#[command(name = "jog", version, about)]
#[expect(clippy::struct_excessive_bools, reason = "CLI flag struct mirrors cog flags")]
pub struct Cli {
    /// Files or directories to process. Reads from stdin when omitted or `-`.
    pub files: Vec<PathBuf>,

    /// Replace input files in-place.
    #[arg(short = 'r', long = "replace", conflicts_with = "output")]
    pub replace: bool,

    /// Check that files would not change; exits with status 5 on drift.
    #[arg(long = "check", conflicts_with_all = ["replace", "output"])]
    pub check: bool,

    /// Checksum generated output to guard against manual edits.
    #[arg(short = 'c', long = "checksum")]
    pub checksum: bool,

    /// Delete generator code from the output, keeping only generated text.
    #[arg(short = 'd', long = "delete-code")]
    pub delete_code: bool,

    /// Define a global string variable (`NAME=VAL`) available to generator code.
    #[arg(short = 'D', value_name = "NAME=VAL")]
    pub globals: Vec<String>,

    /// JavaScript prologue evaluated once before the first block in each file.
    #[arg(short = 'p', long = "prologue", value_name = "JS")]
    pub prologue: Option<String>,

    /// Three space-separated custom markers: `"START END_CODE END_OUT"`.
    #[arg(long = "markers", value_name = "MARKERS")]
    pub markers: Option<String>,

    /// Write output to a specific file instead of stdout (single input only).
    #[arg(short = 'o', long = "output", value_name = "FILE")]
    pub output: Option<PathBuf>,

    /// Allow `jog.readFile` / `jog.readJson` to read outside the current working directory.
    #[arg(long = "allow-outside-cwd")]
    pub allow_outside_cwd: bool,

    /// Include hidden files and directories when scanning recursively (still skips `.git`).
    #[arg(long = "hidden")]
    pub hidden: bool,

    /// Do not respect `.gitignore`, `.ignore`, or global ignore files when scanning recursively.
    #[arg(long = "no-ignore")]
    pub no_ignore: bool,
}
