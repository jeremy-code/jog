use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;

use boa_engine::object::{FunctionObjectBuilder, ObjectInitializer};
use boa_engine::property::Attribute;
use boa_engine::{
    Context, JsArgs, JsNativeError, JsResult, JsValue, NativeFunction, Source, js_string,
};

use crate::engine::JsEngine;
use crate::error::{JogError, Result};
use crate::host_api::{HostContext, OutOptions};

#[derive(Debug)]
struct SharedHost {
    host: HostContext,
    user_error: Option<String>,
}

thread_local! {
    static ACTIVE_HOST: RefCell<Option<Rc<RefCell<SharedHost>>>> = const { RefCell::new(None) };
}

/// RAII guard that binds a `BoaEngine`'s host state for the duration of `eval`
/// and restores any prior binding on drop (including on panic).
struct ActiveHostGuard {
    previous: Option<Rc<RefCell<SharedHost>>>,
}

impl ActiveHostGuard {
    fn enter(state: &Rc<RefCell<SharedHost>>) -> Self {
        let previous = ACTIVE_HOST.with(|slot| slot.borrow_mut().replace(Rc::clone(state)));
        Self { previous }
    }
}

impl Drop for ActiveHostGuard {
    fn drop(&mut self) {
        ACTIVE_HOST.with(|slot| {
            *slot.borrow_mut() = self.previous.take();
        });
    }
}

fn with_active_host<R>(f: impl FnOnce(&mut SharedHost) -> JsResult<R>) -> JsResult<R> {
    let state = ACTIVE_HOST
        .with(|slot| slot.borrow().clone())
        .ok_or_else(|| JsNativeError::error().with_message("jog host state is not active"))?;
    let mut borrowed = state.borrow_mut();
    f(&mut borrowed)
}

/// Pure-Rust JavaScript engine backed by `boa_engine`.
#[derive(Debug)]
pub struct BoaEngine {
    context: Context,
    state: Rc<RefCell<SharedHost>>,
}

impl BoaEngine {
    /// Creates a fresh Boa execution context with the `jog` host API registered.
    ///
    /// # Errors
    /// Returns [`JogError::JsEval`] if registering the `jog` global object fails.
    pub fn new(host: HostContext) -> Result<Self> {
        let mut context = Context::default();
        let in_file = host.in_file.clone();
        let state = Rc::new(RefCell::new(SharedHost { host, user_error: None }));

        register_host_api(&mut context, &in_file)?;

        Ok(Self { context, state })
    }
}

fn register_host_api(context: &mut Context, in_file: &str) -> Result<()> {
    let in_file_get =
        FunctionObjectBuilder::new(context.realm(), NativeFunction::from_fn_ptr(jog_in_file))
            .name(js_string!("get inFile"))
            .build();

    let out_file_get =
        FunctionObjectBuilder::new(context.realm(), NativeFunction::from_fn_ptr(jog_out_file))
            .name(js_string!("get outFile"))
            .build();

    let previous_get =
        FunctionObjectBuilder::new(context.realm(), NativeFunction::from_fn_ptr(jog_previous))
            .name(js_string!("get previous"))
            .build();

    let readonly_enum = Attribute::READONLY | Attribute::ENUMERABLE;

    let jog_obj = ObjectInitializer::new(context)
        .function(NativeFunction::from_fn_ptr(jog_out), js_string!("out"), 2)
        .function(NativeFunction::from_fn_ptr(jog_outl), js_string!("outl"), 2)
        .function(NativeFunction::from_fn_ptr(jog_msg), js_string!("msg"), 1)
        .function(NativeFunction::from_fn_ptr(jog_error), js_string!("error"), 1)
        .function(NativeFunction::from_fn_ptr(jog_read_file), js_string!("readFile"), 1)
        .function(NativeFunction::from_fn_ptr(jog_read_json), js_string!("readJson"), 1)
        .accessor(js_string!("inFile"), Some(in_file_get), None, readonly_enum)
        .accessor(js_string!("outFile"), Some(out_file_get), None, readonly_enum)
        .accessor(js_string!("previous"), Some(previous_get), None, readonly_enum)
        .build();

    context.register_global_property(js_string!("jog"), jog_obj, readonly_enum).map_err(|err| {
        JogError::JsEval { file: in_file.to_owned(), line: 0, message: err.to_string() }
    })
}

fn parse_text_arg(args: &[JsValue], context: &mut Context) -> JsResult<String> {
    let val = args.get_or_undefined(0);
    if val.is_undefined() {
        return Ok(String::new());
    }
    Ok(val.to_string(context)?.to_std_string_escaped())
}

fn parse_out_options(args: &[JsValue], context: &mut Context) -> JsResult<OutOptions> {
    let opts_val = args.get_or_undefined(1);
    let Some(obj) = opts_val.as_object() else {
        return Ok(OutOptions::default());
    };

    let dedent = obj.get(js_string!("dedent"), context)?.to_boolean();
    let trim_val = obj.get(js_string!("trimblanklines"), context)?;
    let trim_blank_lines = if trim_val.is_undefined() {
        obj.get(js_string!("trimBlankLines"), context)?.to_boolean()
    } else {
        trim_val.to_boolean()
    };

    Ok(OutOptions { dedent, trim_blank_lines })
}

fn parse_required_path(args: &[JsValue], fn_name: &str, context: &mut Context) -> JsResult<String> {
    let val = args.get_or_undefined(0);
    if val.is_undefined() {
        return Err(JsNativeError::typ()
            .with_message(format!("{fn_name} requires a path argument"))
            .into());
    }
    Ok(val.to_string(context)?.to_std_string_escaped())
}

fn jog_in_file(_this: &JsValue, _args: &[JsValue], _context: &mut Context) -> JsResult<JsValue> {
    with_active_host(|state| Ok(JsValue::from(js_string!(state.host.in_file.as_str()))))
}

fn jog_out_file(_this: &JsValue, _args: &[JsValue], _context: &mut Context) -> JsResult<JsValue> {
    with_active_host(|state| Ok(JsValue::from(js_string!(state.host.out_file.as_str()))))
}

fn jog_previous(_this: &JsValue, _args: &[JsValue], _context: &mut Context) -> JsResult<JsValue> {
    with_active_host(|state| Ok(JsValue::from(js_string!(state.host.previous.as_str()))))
}

fn jog_out(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let text = parse_text_arg(args, context)?;
    let opts = parse_out_options(args, context)?;
    with_active_host(|state| {
        state.host.out(&text, opts);
        Ok(JsValue::undefined())
    })
}

fn jog_outl(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let text = parse_text_arg(args, context)?;
    let opts = parse_out_options(args, context)?;
    with_active_host(|state| {
        state.host.outl(&text, opts);
        Ok(JsValue::undefined())
    })
}

fn jog_msg(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let text = parse_text_arg(args, context)?;
    eprintln!("{text}");
    Ok(JsValue::undefined())
}

fn jog_error(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let text = parse_text_arg(args, context)?;
    let message = if text.is_empty() { "jog.error() called".to_owned() } else { text };
    with_active_host(|state| {
        state.user_error = Some(message.clone());
        Err(JsNativeError::error().with_message(message).into())
    })
}

fn jog_read_file(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let path = parse_required_path(args, "jog.readFile", context)?;
    let text = with_active_host(|state| {
        state
            .host
            .read_file(Path::new(&path))
            .map_err(|err| JsNativeError::error().with_message(err.to_string()).into())
    })?;
    Ok(JsValue::from(js_string!(text.as_str())))
}

fn jog_read_json(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let path = parse_required_path(args, "jog.readJson", context)?;
    let value = with_active_host(|state| {
        state
            .host
            .read_json(Path::new(&path))
            .map_err(|err| JsNativeError::error().with_message(err.to_string()).into())
    })?;
    JsValue::from_json(&value, context)
}

impl JsEngine for BoaEngine {
    fn set_global_string(&mut self, name: &str, value: &str) -> Result<()> {
        self.context
            .register_global_property(js_string!(name), js_string!(value), Attribute::all())
            .map_err(|err| JogError::JsEval {
                file: self.state.borrow().host.in_file.clone(),
                line: 0,
                message: err.to_string(),
            })
    }

    fn set_previous(&mut self, previous: &str) {
        previous.clone_into(&mut self.state.borrow_mut().host.previous);
    }

    fn eval(&mut self, code: &str, filename: &str, line_offset: usize) -> Result<()> {
        self.state.borrow_mut().user_error = None;
        let _guard = ActiveHostGuard::enter(&self.state);

        // Prepend blank lines so Boa stack traces report the host file's exact line numbers.
        let mut padded = String::with_capacity(line_offset + code.len());
        for _ in 1..line_offset {
            padded.push('\n');
        }
        padded.push_str(code);

        if let Err(err) = self.context.eval(Source::from_bytes(padded.as_bytes())) {
            if let Some(message) = self.state.borrow_mut().user_error.take() {
                return Err(JogError::UserError {
                    file: filename.to_owned(),
                    line: line_offset,
                    message,
                });
            }
            return Err(JogError::JsEval {
                file: filename.to_owned(),
                line: line_offset,
                message: err.to_string(),
            });
        }

        Ok(())
    }

    fn take_output(&mut self) -> String {
        self.state.borrow_mut().host.take_output()
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::BoaEngine;
    use crate::engine::JsEngine;
    use crate::error::JogError;
    use crate::host_api::HostContext;
    use crate::options::JogOptions;
    use crate::parser;

    fn test_engine(base_dir: PathBuf, sandbox_root: Option<PathBuf>) -> BoaEngine {
        let host = HostContext::new("input.rs", "output.rs", base_dir, sandbox_root);
        #[expect(clippy::expect_used, reason = "test engine initialization should not fail")]
        BoaEngine::new(host).expect("BoaEngine should initialize")
    }

    #[test]
    #[expect(clippy::expect_used, reason = "test assertions should not fail")]
    fn out_and_outl_with_options() {
        let mut engine = test_engine(PathBuf::from("."), None);
        engine
            .eval(
                r#"
                jog.out("hello ");
                jog.outl("world");
                jog.outl();
                jog.out("    a\n    b\n", { dedent: true });
                jog.out("\n\n  trimmed  \n\n", { trimblanklines: true });
                "#,
                "input.rs",
                1,
            )
            .expect("eval should succeed");

        assert_eq!(engine.take_output(), "hello world\n\na\nb\n  trimmed  \n");
    }

    #[test]
    #[expect(clippy::expect_used, reason = "test assertions should not fail")]
    fn exposes_file_and_dynamic_previous_properties() {
        let mut engine = test_engine(PathBuf::from("."), None);
        engine.set_previous("old output\n");
        engine
            .eval(
                r"jog.outl(`${jog.inFile}|${jog.outFile}|${jog.previous.trim()}`);",
                "input.rs",
                1,
            )
            .expect("eval should succeed");
        assert_eq!(engine.take_output(), "input.rs|output.rs|old output\n");

        engine.set_previous("updated\n");
        engine.eval("jog.out(jog.previous);", "input.rs", 1).expect("second eval should succeed");
        assert_eq!(engine.take_output(), "updated\n");
    }

    #[test]
    #[expect(clippy::expect_used, reason = "test expects UserError variant")]
    fn jog_error_surfaces_as_user_error() {
        let mut engine = test_engine(PathBuf::from("."), None);
        let err = engine
            .eval(r#"jog.error("boom");"#, "input.rs", 7)
            .expect_err("jog.error should fail eval");
        match err {
            JogError::UserError { file, line, message } => {
                assert_eq!(file, "input.rs");
                assert_eq!(line, 7);
                assert_eq!(message, "boom");
            }
            other => panic!("expected UserError, got {other:?}"),
        }
    }

    #[test]
    #[expect(clippy::expect_used, reason = "test fixtures should not fail")]
    fn read_file_and_read_json_respect_sandbox() {
        let dir = tempfile::tempdir().expect("tempdir should be created");
        let text_path = dir.path().join("note.txt");
        let json_path = dir.path().join("data.json");
        std::fs::write(&text_path, "hello from file").expect("write note.txt");
        std::fs::write(&json_path, r#"{"items":["a","b"],"count":2}"#).expect("write data.json");

        let mut engine = test_engine(dir.path().to_path_buf(), Some(dir.path().to_path_buf()));
        engine
            .eval(
                r#"
                const note = jog.readFile("note.txt");
                const data = jog.readJson("data.json");
                jog.outl(`${note}:${data.items.join(",")}:${data.count}`);
                "#,
                "input.rs",
                1,
            )
            .expect("readFile and readJson should succeed");
        assert_eq!(engine.take_output(), "hello from file:a,b:2\n");

        let escape_err = engine.eval(r#"jog.readFile("../Cargo.toml");"#, "input.rs", 1);
        assert!(escape_err.is_err());
    }

    #[test]
    #[expect(clippy::expect_used, reason = "end-to-end parser + Boa test should succeed")]
    fn end_to_end_parser_with_boa_engine() {
        let input = "\
<!-- [[[jog
for (const name of ['alpha', 'beta']) {
  jog.outl(`- ${name}`);
}
]]] -->
stale
<!-- [[[end]]] -->
";
        let expected = "\
<!-- [[[jog
for (const name of ['alpha', 'beta']) {
  jog.outl(`- ${name}`);
}
]]] -->
- alpha
- beta
<!-- [[[end]]] -->
";

        let opts = JogOptions::default();
        let output = parser::process_str(input, "README.md", &opts, || {
            Ok(test_engine(PathBuf::from("."), None))
        })
        .expect("process_str should succeed");

        assert_eq!(output, expected);
    }
}
