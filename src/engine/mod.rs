pub mod boa;

use crate::error::Result;

/// Abstraction over a per-file JavaScript runtime.
///
/// Keeping the parser coupled only to this trait allows swapping or testing
/// alternative runtimes (e.g., Boa vs. a mock engine in unit tests).
pub trait JsEngine {
    /// Injects a global string variable (used for `-D key=val`).
    ///
    /// # Errors
    /// Returns an error if the identifier cannot be bound in the runtime.
    fn set_global_string(&mut self, name: &str, value: &str) -> Result<()>;

    /// Updates `jog.previous` before evaluating a generator block.
    fn set_previous(&mut self, previous: &str);

    /// Evaluates JavaScript source belonging to `filename`, starting at 1-based `line_offset`.
    ///
    /// # Errors
    /// Returns [`crate::error::JogError::JsEval`] or [`crate::error::JogError::UserError`] on failure.
    fn eval(&mut self, code: &str, filename: &str, line_offset: usize) -> Result<()>;

    /// Drains and returns the output emitted by `jog.out` / `jog.outl` during the last `eval`.
    fn take_output(&mut self) -> String;
}
