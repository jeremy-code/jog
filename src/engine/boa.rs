use std::cell::RefCell;
use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use boa_engine::builtins::promise::PromiseState;
use boa_engine::module::{Module, ModuleLoader, ModuleRequest, Referrer};
use boa_engine::object::{FunctionObjectBuilder, ObjectInitializer};
use boa_engine::property::Attribute;
use boa_engine::{
    Context, JsArgs, JsError, JsNativeError, JsResult, JsString, JsValue, NativeFunction, Script,
    Source, js_string,
};
use oxc_resolver::{ResolveError, ResolveOptions, Resolver};
use swc_common::SourceMap;
use swc_common::errors::Handler;
use swc_common::sync::Lrc;
use swc_ts_fast_strip::{Mode, Options as TsStripOptions};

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

#[derive(Clone, Default)]
struct DiagnosticBuffer(Arc<Mutex<Vec<u8>>>);

impl io::Write for DiagnosticBuffer {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if let Ok(mut guard) = self.0.lock() {
            guard.extend_from_slice(buf);
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn is_typescript_path(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("ts") || ext.eq_ignore_ascii_case("mts"))
}

fn is_commonjs_path(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("cjs") || ext.eq_ignore_ascii_case("cts"))
}

fn strip_typescript(source: String, path: &Path) -> JsResult<String> {
    let map: Lrc<SourceMap> = Lrc::default();
    let diagnostic_buffer = DiagnosticBuffer::default();
    let handler =
        Handler::with_emitter_writer(Box::new(diagnostic_buffer.clone()), Some(map.clone()));
    let options = TsStripOptions {
        module: Some(true),
        filename: Some(path.display().to_string()),
        mode: Mode::StripOnly,
        ..TsStripOptions::default()
    };

    swc_ts_fast_strip::operate(&map, &handler, source, options).map(|output| output.code).map_err(
        |err| {
            let details = diagnostic_buffer
                .0
                .lock()
                .ok()
                .map(|bytes| String::from_utf8_lossy(&bytes).trim().to_owned())
                .unwrap_or_default();
            let message = if details.is_empty() {
                format!("failed to strip TypeScript in `{}`: {err}", path.display())
            } else {
                format!(
                    "failed to strip TypeScript in `{}`: {err}
{details}",
                    path.display()
                )
            };
            JsNativeError::syntax().with_message(message).into()
        },
    )
}

/// Module loader for local JS/TS files and pure-JS ESM `node_modules` packages.
#[derive(Debug)]
struct LocalModuleLoader {
    resolver: Resolver,
    base_dir: PathBuf,
    sandbox_root: Option<PathBuf>,
    cache: RefCell<HashMap<PathBuf, Module>>,
}

impl LocalModuleLoader {
    fn new(base_dir: PathBuf, sandbox_root: Option<PathBuf>) -> Self {
        let resolver = Resolver::new(ResolveOptions {
            condition_names: vec!["import".into(), "module".into(), "default".into()],
            main_fields: vec!["module".into(), "main".into()],
            extensions: vec![".mts".into(), ".ts".into(), ".mjs".into(), ".js".into()],
            extension_alias: vec![
                (".js".into(), vec![".ts".into(), ".js".into()]),
                (".mjs".into(), vec![".mts".into(), ".mjs".into()]),
            ],
            builtin_modules: true,
            ..ResolveOptions::default()
        });
        Self { resolver, base_dir, sandbox_root, cache: RefCell::new(HashMap::new()) }
    }

    fn resolve_and_load(
        &self,
        referrer: &Referrer,
        specifier: &JsString,
        context: &mut Context,
    ) -> JsResult<Module> {
        let spec = specifier.to_std_string_escaped();
        let is_local_path =
            spec.starts_with("./") || spec.starts_with("../") || Path::new(&spec).is_absolute();

        let raw_dir = referrer
            .path()
            .and_then(Path::parent)
            .filter(|dir| !dir.as_os_str().is_empty())
            .unwrap_or(&self.base_dir);
        let referrer_dir = std::fs::canonicalize(raw_dir).unwrap_or_else(|_| raw_dir.to_path_buf());

        let resolution = self.resolver.resolve(&referrer_dir, &spec).map_err(|err| match err {
            ResolveError::Builtin { resolved, .. } => JsNativeError::typ().with_message(format!(
                "Node built-in module `{resolved}` is not supported (pure-JS ESM only)"
            )),
            other => JsNativeError::error()
                .with_message(format!("failed to resolve module `{spec}`: {other}")),
        })?;

        let resolved_path = resolution.full_path();
        if is_commonjs_path(&resolved_path) {
            return Err(JsNativeError::typ()
                .with_message(format!("CommonJS module `{spec}` is not supported (ESM only)"))
                .into());
        }

        let canonical = std::fs::canonicalize(&resolved_path).map_err(|err| {
            JsNativeError::error().with_message(format!("failed to resolve module `{spec}`: {err}"))
        })?;

        if is_local_path
            && let Some(ref root) = self.sandbox_root
            && !canonical.starts_with(root)
        {
            return Err(JsNativeError::error()
                .with_message(format!("path escapes sandbox root: {}", canonical.display()))
                .into());
        }

        if let Some(cached) = self.cache.borrow().get(&canonical).cloned() {
            return Ok(cached);
        }

        let module = if is_typescript_path(&canonical) {
            let source_text = std::fs::read_to_string(&canonical).map_err(|err| {
                JsNativeError::error()
                    .with_message(format!("failed to read module `{spec}`: {err}"))
            })?;
            let stripped = strip_typescript(source_text, &canonical)?;
            Module::parse(
                Source::from_reader(stripped.as_bytes(), Some(&canonical)),
                None,
                context,
            )?
        } else {
            Module::parse(
                Source::from_filepath(&canonical).map_err(|err| {
                    JsNativeError::error()
                        .with_message(format!("failed to read module `{spec}`: {err}"))
                })?,
                None,
                context,
            )?
        };

        self.cache.borrow_mut().insert(canonical, module.clone());
        Ok(module)
    }
}

impl ModuleLoader for LocalModuleLoader {
    #[expect(clippy::future_not_send, reason = "Boa's Context and Module are single-threaded")]
    fn load_imported_module(
        self: Rc<Self>,
        referrer: Referrer,
        request: ModuleRequest,
        context: &RefCell<&mut Context>,
    ) -> impl Future<Output = JsResult<Module>> {
        let mut ctx = context.borrow_mut();
        std::future::ready(self.resolve_and_load(&referrer, request.specifier(), &mut ctx))
    }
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
    /// Returns [`JogError::JsEval`] if building the context or registering `jog` fails.
    pub fn new(host: HostContext) -> Result<Self> {
        let in_file = host.in_file.clone();
        let loader =
            Rc::new(LocalModuleLoader::new(host.base_dir.clone(), host.sandbox_root.clone()));
        let mut context = Context::builder().module_loader(loader).build().map_err(|err| {
            JogError::JsEval { file: in_file.clone(), line: 0, message: err.to_string() }
        })?;
        let state = Rc::new(RefCell::new(SharedHost { host, user_error: None }));

        register_host_api(&mut context, &in_file)?;

        Ok(Self { context, state })
    }

    fn eval_module(&mut self, module: &Module) -> JsResult<()> {
        let promise = module.load_link_evaluate(&mut self.context);
        self.context.run_jobs()?;

        match promise.state() {
            PromiseState::Fulfilled(_) => Ok(()),
            PromiseState::Rejected(reason) => Err(JsError::from_opaque(reason)),
            PromiseState::Pending => Err(JsNativeError::error()
                .with_message("module evaluation did not settle (unresolved top-level promise)")
                .into()),
        }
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

        let eval_result =
            match Script::parse(Source::from_bytes(padded.as_bytes()), None, &mut self.context) {
                Ok(script) => script.evaluate(&mut self.context).map(|_| ()),
                Err(script_err) => {
                    match Module::parse(
                        Source::from_bytes(padded.as_bytes()),
                        None,
                        &mut self.context,
                    ) {
                        Ok(module) => self.eval_module(&module),
                        Err(_) => Err(script_err),
                    }
                }
            };

        if let Err(err) = eval_result {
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

    #[test]
    #[expect(clippy::expect_used, reason = "test fixtures should not fail")]
    fn imports_local_js_modules_with_transitive_deps_and_caching() {
        let dir = tempfile::tempdir().expect("tempdir should be created");
        let sub_dir = dir.path().join("sub");
        std::fs::create_dir(&sub_dir).expect("create sub dir");

        std::fs::write(
            sub_dir.join("fmt.js"),
            "export function shout(s) { return s.toUpperCase(); }
",
        )
        .expect("write fmt.js");
        std::fs::write(
            dir.path().join("helpers.js"),
            "import { shout } from './sub/fmt.js';
export let loads = 0;
loads += 1;
export function greet(name) { return `hello ${shout(name)}`; }
",
        )
        .expect("write helpers.js");

        let mut engine = test_engine(dir.path().to_path_buf(), Some(dir.path().to_path_buf()));
        engine
            .eval(
                r"
                import { greet, loads } from './helpers.js';
                jog.outl(`${greet('world')}:${loads}`);
                ",
                "README.md",
                1,
            )
            .expect("first module block should succeed");
        assert_eq!(
            engine.take_output(),
            "hello WORLD:1
"
        );

        // Second block importing the same module reuses the cached module instance.
        engine
            .eval(
                r"
                import { loads } from './helpers.js';
                jog.outl(`loads=${loads}`);
                ",
                "README.md",
                10,
            )
            .expect("second module block should reuse cached module");
        assert_eq!(
            engine.take_output(),
            "loads=1
"
        );
    }

    #[test]
    #[expect(clippy::expect_used, reason = "test fixtures should not fail")]
    fn resolves_esm_node_modules_exports_subpaths_and_hoisting() {
        let root = tempfile::tempdir().expect("root tempdir");
        let pkg_dir = root.path().join("packages/app");
        let nm = root.path().join("node_modules");
        let acme_dir = nm.join("@acme/utils");
        let my_pkg_dir = nm.join("my-pkg");

        std::fs::create_dir_all(&pkg_dir).expect("create packages/app");
        std::fs::create_dir_all(&acme_dir).expect("create @acme/utils");
        std::fs::create_dir_all(&my_pkg_dir).expect("create my-pkg");

        std::fs::write(
            acme_dir.join("package.json"),
            r#"{"name":"@acme/utils","type":"module","exports":"./index.js"}"#,
        )
        .expect("write @acme/utils package.json");
        std::fs::write(acme_dir.join("index.js"), "export function wrap(s) { return `[${s}]`; }\n")
            .expect("write @acme/utils index.js");

        // Dual-published package: resolver must pick the `import` ESM condition, not `require`.
        std::fs::write(
            my_pkg_dir.join("package.json"),
            r#"{
                "name": "my-pkg",
                "type": "module",
                "exports": {
                    ".": { "import": "./esm.js", "require": "./cjs.cjs" },
                    "./upper": "./upper.mjs"
                }
            }"#,
        )
        .expect("write my-pkg package.json");
        std::fs::write(
            my_pkg_dir.join("esm.js"),
            "import { wrap } from '@acme/utils';\nexport function tag(s) { return wrap(s); }\n",
        )
        .expect("write my-pkg esm.js");
        std::fs::write(my_pkg_dir.join("cjs.cjs"), "module.exports = { tag: () => 'bad' };\n")
            .expect("write my-pkg cjs.cjs");
        std::fs::write(
            my_pkg_dir.join("upper.mjs"),
            "export function upper(s) { return s.toUpperCase(); }\n",
        )
        .expect("write my-pkg upper.mjs");

        // Even with sandbox_root set to `packages/app`, hoisted `node_modules` resolves cleanly.
        let mut engine = test_engine(pkg_dir.clone(), Some(pkg_dir));
        engine
            .eval(
                r"
                import { tag } from 'my-pkg';
                import { upper } from 'my-pkg/upper';
                jog.outl(tag(upper('jog')));
                ",
                "README.md",
                1,
            )
            .expect("ESM node_modules imports should succeed");
        assert_eq!(engine.take_output(), "[JOG]\n");
    }

    #[test]
    #[expect(clippy::expect_used, reason = "test fixtures should not fail")]
    fn module_imports_reject_builtins_cjs_and_sandbox_escapes() {
        let outer = tempfile::tempdir().expect("outer tempdir");
        let sandbox = outer.path().join("project");
        let cjs_pkg = sandbox.join("node_modules/cjs-only");
        std::fs::create_dir_all(&cjs_pkg).expect("create cjs-only pkg");
        std::fs::write(outer.path().join("secret.js"), "export const x = 1;\n")
            .expect("write outside module");
        std::fs::write(cjs_pkg.join("package.json"), r#"{"name":"cjs-only","main":"./index.cjs"}"#)
            .expect("write cjs package.json");
        std::fs::write(cjs_pkg.join("index.cjs"), "module.exports = 42;\n")
            .expect("write cjs index");

        let mut engine = test_engine(sandbox.clone(), Some(sandbox));

        let builtin_err = engine
            .eval("import fs from 'node:fs';", "README.md", 1)
            .expect_err("node builtin should fail");
        assert!(builtin_err.to_string().contains("Node built-in module"));

        let cjs_err = engine
            .eval("import x from 'cjs-only';", "README.md", 1)
            .expect_err("cjs entry should fail");
        assert!(cjs_err.to_string().contains("CommonJS module"));

        let escape_err = engine
            .eval("import { x } from '../secret.js';", "README.md", 1)
            .expect_err("sandbox escape should fail");
        assert!(escape_err.to_string().contains("escapes sandbox root"));
    }

    #[test]
    #[expect(clippy::expect_used, reason = "test expects UserError from imported module")]
    fn jog_error_inside_imported_module_surfaces_as_user_error() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(
            dir.path().join("fail.js"),
            "export function boom() { jog.error('bad'); }
",
        )
        .expect("write fail.js");

        let mut engine = test_engine(dir.path().to_path_buf(), Some(dir.path().to_path_buf()));
        let err = engine
            .eval("import { boom } from './fail.js'; boom();", "README.md", 4)
            .expect_err("jog.error in module should fail");
        assert!(
            matches!(err, JogError::UserError { line: 4, ref message, .. } if message == "bad")
        );
    }

    #[test]
    #[expect(clippy::expect_used, reason = "test fixtures should not fail")]
    fn imports_typescript_ts_and_mts_modules_with_extension_alias() {
        let dir = tempfile::tempdir().expect("tempdir should be created");

        std::fs::write(
            dir.path().join("types.ts"),
            "export interface User {
    name: string;
    age: number;
}
",
        )
        .expect("write types.ts");

        std::fs::write(
            dir.path().join("fmt.mts"),
            "import type { User } from './types.js';

export function formatUser(user: User): string {
    const label = user.name as string;
    return `${label} (${user.age})`;
}
",
        )
        .expect("write fmt.mts");

        let mut engine = test_engine(dir.path().to_path_buf(), Some(dir.path().to_path_buf()));
        engine
            .eval(
                r"
                import { formatUser } from './fmt.mjs';
                jog.outl(formatUser({ name: 'Ada', age: 36 }));
                ",
                "README.md",
                1,
            )
            .expect("TypeScript module import should succeed");
        assert_eq!(
            engine.take_output(),
            "Ada (36)
"
        );
    }

    #[test]
    #[expect(clippy::expect_used, reason = "test fixtures should not fail")]
    fn typescript_strip_preserves_lines_and_rejects_non_erasable_syntax() {
        let dir = tempfile::tempdir().expect("tempdir should be created");

        let ts_src = "export interface Entry {
    id: number;
    label: string;
}

export function render(entry: Entry): string {
    return `${entry.id}:${entry.label}`;
}
";
        let stripped = super::strip_typescript(ts_src.to_owned(), &dir.path().join("entry.ts"))
            .expect("erasable TypeScript should strip cleanly");
        assert_eq!(stripped.lines().count(), ts_src.lines().count());
        assert_eq!(
            stripped.lines().nth(5).map(str::trim),
            Some("export function render(entry       )         {")
        );

        std::fs::write(
            dir.path().join("bad.ts"),
            "export enum Color { Red, Blue }
",
        )
        .expect("write enum file");
        std::fs::write(
            dir.path().join("legacy.cts"),
            "export const x: number = 1;
",
        )
        .expect("write cts file");

        let mut engine = test_engine(dir.path().to_path_buf(), Some(dir.path().to_path_buf()));
        let enum_err = engine
            .eval("import { Color } from './bad.ts'; jog.outl(Color.Red);", "README.md", 1)
            .expect_err("enum should fail in StripOnly mode");
        assert!(enum_err.to_string().contains("UnsupportedSyntax"));

        let cts_err = engine
            .eval("import { x } from './legacy.cts'; jog.outl(x);", "README.md", 1)
            .expect_err(".cts should be rejected as CommonJS");
        assert!(cts_err.to_string().contains("CommonJS module"));
    }
}
