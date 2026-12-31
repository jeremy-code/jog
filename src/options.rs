use std::collections::BTreeMap;
use std::path::PathBuf;

use crate::cli::Cli;
use crate::error::{JogError, Result};

/// Default marker strings matching the `jog` specification.
pub const DEFAULT_START_MARKER: &str = "[[[jog";
pub const DEFAULT_END_CODE_MARKER: &str = "]]]";
pub const DEFAULT_END_OUT_MARKER: &str = "[[[end]]]";

/// Delimiter tokens recognized by the marker parser.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Markers {
    pub start: String,
    pub end_code: String,
    pub end_out: String,
}

impl Default for Markers {
    fn default() -> Self {
        Self {
            start: DEFAULT_START_MARKER.to_owned(),
            end_code: DEFAULT_END_CODE_MARKER.to_owned(),
            end_out: DEFAULT_END_OUT_MARKER.to_owned(),
        }
    }
}

impl Markers {
    /// Parses a `"START END_CODE END_OUT"` string into [`Markers`].
    ///
    /// # Errors
    /// Returns [`JogError::InvalidOption`] if the input does not contain exactly three whitespace-delimited tokens.
    pub fn parse(spec: &str) -> Result<Self> {
        let parts: Vec<&str> = spec.split_whitespace().collect();
        let [start, end_code, end_out] = parts.as_slice() else {
            return Err(JogError::InvalidOption(format!(
                "--markers requires exactly 3 space-separated tokens, got {}",
                parts.len()
            )));
        };

        Ok(Self {
            start: (*start).to_owned(),
            end_code: (*end_code).to_owned(),
            end_out: (*end_out).to_owned(),
        })
    }
}

/// Resolved runtime configuration for `jog`.
#[derive(Debug, Clone)]
#[expect(clippy::struct_excessive_bools, reason = "Direct mapping of CLI behavior flags")]
pub struct JogOptions {
    pub files: Vec<PathBuf>,
    pub replace: bool,
    pub check: bool,
    pub checksum: bool,
    pub delete_code: bool,
    pub globals: BTreeMap<String, String>,
    pub prologue: Option<String>,
    pub markers: Markers,
    pub output: Option<PathBuf>,
    pub allow_outside_cwd: bool,
}

impl Default for JogOptions {
    fn default() -> Self {
        Self {
            files: Vec::new(),
            replace: false,
            check: false,
            checksum: false,
            delete_code: false,
            globals: BTreeMap::new(),
            prologue: None,
            markers: Markers::default(),
            output: None,
            allow_outside_cwd: false,
        }
    }
}

impl TryFrom<Cli> for JogOptions {
    type Error = JogError;

    fn try_from(cli: Cli) -> Result<Self> {
        let markers = match cli.markers {
            Some(ref spec) => Markers::parse(spec)?,
            None => Markers::default(),
        };

        let mut globals = BTreeMap::new();
        for entry in cli.globals {
            let Some((key, value)) = entry.split_once('=') else {
                return Err(JogError::InvalidOption(format!(
                    "-D expects NAME=VAL, got `{entry}`"
                )));
            };
            if key.is_empty() {
                return Err(JogError::InvalidOption(format!(
                    "-D variable name cannot be empty in `{entry}`"
                )));
            }
            globals.insert(key.to_owned(), value.to_owned());
        }

        if cli.output.is_some() && cli.files.len() > 1 {
            return Err(JogError::InvalidOption(
                "-o/--output can only be used with a single input file or stdin".to_owned(),
            ));
        }

        Ok(Self {
            files: cli.files,
            replace: cli.replace,
            check: cli.check,
            checksum: cli.checksum,
            delete_code: cli.delete_code,
            globals,
            prologue: cli.prologue,
            markers,
            output: cli.output,
            allow_outside_cwd: cli.allow_outside_cwd,
        })
    }
}
