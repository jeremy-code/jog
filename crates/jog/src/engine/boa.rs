use std::cell::RefCell;
use std::rc::Rc;

use boa_engine::Context;

use crate::engine::JsEngine;
use crate::error::{JogError, Result};
use crate::host_api::HostContext;

/// Pure-Rust JavaScript engine backed by `boa_engine`.
#[derive(Debug)]
pub struct BoaEngine {
    context: Context,
    host: Rc<RefCell<HostContext>>,
}

impl BoaEngine {
    /// Creates a fresh Boa execution context with the `jog` host API registered.
    ///
    /// # Errors
    /// Returns [`JogError::JsEval`] if registering the `jog` global object fails.
    pub fn new(host: HostContext) -> Result<Self> {
        let mut context = Context::default();
        let host = Rc::new(RefCell::new(host));

        register_host_api(&mut context, Rc::clone(&host))?;

        Ok(Self { context, host })
    }
}

#[expect(clippy::unnecessary_wraps, reason = "will return errors once bindings are added")]
fn register_host_api(_context: &mut Context, _host: Rc<RefCell<HostContext>>) -> Result<()> {
    // Phase 1 TODO: Register global `jog` object with:
    // - jog.out(text, opts?)
    // - jog.outl(text, opts?)
    // - jog.inFile / jog.outFile / jog.previous
    // - jog.msg(text) / jog.error(text)
    // - jog.readFile(path) / jog.readJson(path)
    Ok(())
}

impl JsEngine for BoaEngine {
    fn set_global_string(&mut self, name: &str, value: &str) -> Result<()> {
        self.context
            .register_global_property(
                boa_engine::js_string!(name),
                boa_engine::js_string!(value),
                boa_engine::property::Attribute::all(),
            )
            .map_err(|err| JogError::JsEval {
                file: self.host.borrow().in_file.clone(),
                line: 0,
                message: err.to_string(),
            })
    }

    fn set_previous(&mut self, previous: &str) {
        previous.clone_into(&mut self.host.borrow_mut().previous);
    }

    fn eval(&mut self, code: &str, filename: &str, line_offset: usize) -> Result<()> {
        // Prepend blank lines so Boa stack traces report the host file's exact line numbers.
        let mut padded = String::with_capacity(line_offset + code.len());
        for _ in 1..line_offset {
            padded.push('\n');
        }
        padded.push_str(code);

        self.context.eval(boa_engine::Source::from_bytes(padded.as_bytes())).map(|_| ()).map_err(
            |err| JogError::JsEval {
                file: filename.to_owned(),
                line: line_offset,
                message: err.to_string(),
            },
        )
    }

    fn take_output(&mut self) -> String {
        self.host.borrow_mut().take_output()
    }
}
