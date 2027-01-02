use std::path::{Path, PathBuf};

use boa_engine::value::TryFromJs;
use boa_engine::{Context, JsResult, JsValue};

use crate::error::{JogError, Result};
use crate::whitespace;

/// Formatting options accepted by `jog.out(text, opts)` and `jog.outl(text, opts)`.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, TryFromJs)]
#[boa(rename_all = "camelCase")]
pub struct OutOptions {
    #[boa(from_js_with = "default_if_undefined")]
    pub dedent: bool,
    #[boa(from_js_with = "default_if_undefined")]
    pub trim_blank_lines: bool,
}

fn default_if_undefined<T>(value: &JsValue, context: &mut Context) -> JsResult<T>
where
    T: TryFromJs + Default,
{
    if value.is_undefined() { Ok(T::default()) } else { T::try_from_js(value, context) }
}

/// Per-file host state exposed to JavaScript through the global `jog` object.
#[derive(Clone, Debug)]
pub struct HostContext {
    pub in_file: String,
    pub out_file: String,
    pub previous: String,
    pub sandbox_root: Option<PathBuf>,
    pub base_dir: PathBuf,
    output_buf: String,
}

impl HostContext {
    /// Creates a new host context for a single file.
    #[must_use]
    pub fn new(
        in_file: impl Into<String>,
        out_file: impl Into<String>,
        base_dir: PathBuf,
        sandbox_root: Option<PathBuf>,
    ) -> Self {
        let sandbox_root = sandbox_root.map(|root| std::fs::canonicalize(&root).unwrap_or(root));
        Self {
            in_file: in_file.into(),
            out_file: out_file.into(),
            previous: String::new(),
            sandbox_root,
            base_dir,
            output_buf: String::new(),
        }
    }

    /// Appends `text` to the current block's output buffer.
    pub fn out(&mut self, text: &str, opts: OutOptions) {
        if !opts.dedent && !opts.trim_blank_lines {
            self.output_buf.push_str(text);
            return;
        }

        let mut formatted = if opts.dedent { whitespace::dedent(text) } else { text.to_owned() };

        if opts.trim_blank_lines {
            formatted = whitespace::trim_blank_lines(&formatted);
        }

        self.output_buf.push_str(&formatted);
    }

    /// Appends `text` followed by a newline (`\n`) to the current block's output buffer.
    pub fn outl(&mut self, text: &str, opts: OutOptions) {
        self.out(text, opts);
        self.output_buf.push('\n');
    }

    /// Drains and returns the accumulated output buffer for the current block.
    pub fn take_output(&mut self) -> String {
        std::mem::take(&mut self.output_buf)
    }

    /// Reads a UTF-8 file relative to the current file (enforcing sandbox restrictions when active).
    ///
    /// # Errors
    /// Returns [`JogError::SandboxViolation`] if the canonicalized path escapes `sandbox_root`,
    /// or [`JogError::Io`] if reading fails.
    pub fn read_file(&self, rel_or_abs: &Path) -> Result<String> {
        let candidate = if rel_or_abs.is_absolute() {
            rel_or_abs.to_path_buf()
        } else {
            self.base_dir.join(rel_or_abs)
        };

        let canonical = std::fs::canonicalize(&candidate)
            .map_err(|source| JogError::from_io_error(source, candidate.clone()))?;

        if let Some(ref root) = self.sandbox_root
            && !canonical.starts_with(root)
        {
            return Err(JogError::SandboxViolation(canonical));
        }

        std::fs::read_to_string(&canonical)
            .map_err(|source| JogError::Io { path: canonical, source })
    }

    /// Reads and parses a JSON file via [`Self::read_file`].
    ///
    /// # Errors
    /// Returns [`JogError::SandboxViolation`], [`JogError::Io`], or [`JogError::UserError`] on invalid JSON.
    pub fn read_json(&self, path: &Path) -> Result<serde_json::Value> {
        let raw_json = self.read_file(path)?;
        serde_json::from_str(&raw_json).map_err(|err| JogError::UserError {
            file: self.in_file.clone(),
            line: 0,
            message: format!("failed to parse JSON from {}: {err}", path.display()),
        })
    }
}
