use std::borrow::Cow;
use std::collections::HashSet;
use std::io::{self, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use ignore::WalkBuilder;
use rayon::prelude::*;

use crate::engine::boa::BoaEngine;
use crate::error::{EXIT_CODE_CHECK_FAILED, JogError, Result};
use crate::host_api::HostContext;
use crate::options::JogOptions;
use crate::parser;

/// Summary of a `jog` CLI invocation.
#[derive(Debug, Default)]
pub struct RunOutcome {
    /// Files that differed from generated output during `--check`.
    pub drifted_files: Vec<PathBuf>,
}

impl RunOutcome {
    #[must_use]
    pub fn exit_code(&self) -> ExitCode {
        if self.drifted_files.is_empty() {
            ExitCode::SUCCESS
        } else {
            ExitCode::from(EXIT_CODE_CHECK_FAILED)
        }
    }
}

#[derive(Debug)]
struct DiscoveredFile {
    path: PathBuf,
    from_dir: bool,
}

/// Executes `jog` according to `options`.
///
/// # Errors
/// Returns I/O, parse, checksum, or JavaScript execution errors.
pub fn run(options: &JogOptions) -> Result<RunOutcome> {
    if options.files.is_empty() || (options.files.len() == 1 && options.files[0].as_os_str() == "-")
    {
        return run_stdin(options);
    }

    if options.output.is_some() && options.files.iter().any(|path| path.is_dir()) {
        return Err(JogError::InvalidOption(
            "-o/--output cannot be used with directory inputs".to_owned(),
        ));
    }

    let targets = discover_files(options)?;
    if options.output.is_some() && targets.len() > 1 {
        return Err(JogError::InvalidOption(
            "-o/--output can only be used with a single input file or stdin".to_owned(),
        ));
    }

    let cwd = std::env::current_dir()
        .map_err(|source| JogError::Io { path: PathBuf::from("."), source })?;
    let sandbox_root =
        (!options.allow_outside_cwd).then(|| std::fs::canonicalize(&cwd).unwrap_or(cwd));

    let results: Vec<(PathBuf, bool)> = if options.replace || options.check {
        targets
            .par_iter()
            .map(|target| process_file(target, options, sandbox_root.as_deref()))
            .collect::<Result<Vec<_>>>()?
    } else {
        targets
            .iter()
            .map(|target| process_file(target, options, sandbox_root.as_deref()))
            .collect::<Result<Vec<_>>>()?
    };

    if !options.check {
        return Ok(RunOutcome::default());
    }

    let mut drifted_files: Vec<PathBuf> =
        results.into_iter().filter_map(|(path, changed)| changed.then_some(path)).collect();
    drifted_files.sort();

    for path in &drifted_files {
        eprintln!("jog: {} is out of date", path.display());
    }

    Ok(RunOutcome { drifted_files })
}

fn run_stdin(options: &JogOptions) -> Result<RunOutcome> {
    let mut input = String::new();
    io::stdin()
        .read_to_string(&mut input)
        .map_err(|source| JogError::Io { path: PathBuf::from("<stdin>"), source })?;

    let cwd = std::env::current_dir()
        .map_err(|source| JogError::Io { path: PathBuf::from("."), source })?;
    let sandbox_root = (!options.allow_outside_cwd).then(|| cwd.clone());

    let out_file = options
        .output
        .as_ref()
        .map_or_else(|| "<stdout>".to_owned(), |path| path.display().to_string());
    let rendered = parser::process_str(&input, "<stdin>", options, || {
        let host = HostContext::new("<stdin>", out_file.clone(), cwd.clone(), sandbox_root.clone());
        BoaEngine::new(host)
    })?;

    if options.check {
        let changed = matches!(&rendered, Cow::Owned(out) if out != &input);
        let drifted = if changed { vec![PathBuf::from("<stdin>")] } else { Vec::new() };
        return Ok(RunOutcome { drifted_files: drifted });
    }

    write_output(&rendered, options.output.as_deref())?;
    Ok(RunOutcome::default())
}

fn process_file(
    target: &DiscoveredFile,
    options: &JogOptions,
    sandbox_root: Option<&Path>,
) -> Result<(PathBuf, bool)> {
    let path = &target.path;
    let bytes =
        std::fs::read(path).map_err(|source| JogError::Io { path: path.clone(), source })?;

    let input = match std::str::from_utf8(&bytes) {
        Ok(text) => text,
        Err(_) if target.from_dir => return Ok((path.clone(), false)),
        Err(err) => {
            return Err(JogError::Io {
                path: path.clone(),
                source: io::Error::new(io::ErrorKind::InvalidData, err),
            });
        }
    };

    let filename = path.display().to_string();
    let base_dir = path.parent().map_or_else(|| PathBuf::from("."), Path::to_path_buf);

    let out_file = options.output.as_ref().map_or_else(
        || {
            if options.replace || options.check { filename.clone() } else { "<stdout>".to_owned() }
        },
        |out_path| out_path.display().to_string(),
    );

    let rendered = parser::process_str(input, &filename, options, || {
        let host = HostContext::new(
            filename.clone(),
            out_file.clone(),
            base_dir.clone(),
            sandbox_root.map(Path::to_path_buf),
        );
        BoaEngine::new(host)
    })?;

    let changed = matches!(&rendered, Cow::Owned(out) if out != input);

    if options.check {
        return Ok((path.clone(), changed));
    }

    if options.replace {
        if changed {
            atomic_write(path, &rendered)?;
        }
    } else {
        write_output(&rendered, options.output.as_deref())?;
    }

    Ok((path.clone(), changed))
}

fn discover_files(options: &JogOptions) -> Result<Vec<DiscoveredFile>> {
    let mut files = Vec::new();
    let mut seen = HashSet::new();

    for input in &options.files {
        if input.is_file() {
            let key = std::fs::canonicalize(input).unwrap_or_else(|_| input.clone());
            if seen.insert(key) {
                files.push(DiscoveredFile { path: input.clone(), from_dir: false });
            }
        } else if input.is_dir() {
            let mut builder = WalkBuilder::new(input);
            builder
                .hidden(!options.hidden)
                .ignore(!options.no_ignore)
                .git_ignore(!options.no_ignore)
                .git_global(!options.no_ignore)
                .git_exclude(!options.no_ignore)
                .filter_entry(|entry| entry.file_name() != ".git");

            for entry in builder.build() {
                let entry = entry.map_err(|err| JogError::Io {
                    path: input.clone(),
                    source: io::Error::other(err),
                })?;
                if entry.file_type().is_some_and(|ft| ft.is_file()) {
                    let path = entry.into_path();
                    let key = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
                    if seen.insert(key) {
                        files.push(DiscoveredFile { path, from_dir: true });
                    }
                }
            }
        } else {
            return Err(JogError::Io {
                path: input.clone(),
                source: io::Error::new(io::ErrorKind::NotFound, "path not found"),
            });
        }
    }

    files.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(files)
}

fn atomic_write(path: &Path, contents: &str) -> Result<()> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let existing_perms = std::fs::metadata(path).ok().map(|meta| meta.permissions());
    let mut tmp = tempfile::NamedTempFile::new_in(parent)
        .map_err(|source| JogError::Io { path: path.to_path_buf(), source })?;
    if let Some(perms) = existing_perms {
        tmp.as_file()
            .set_permissions(perms)
            .map_err(|source| JogError::Io { path: path.to_path_buf(), source })?;
    }
    tmp.write_all(contents.as_bytes())
        .map_err(|source| JogError::Io { path: path.to_path_buf(), source })?;
    tmp.persist(path)
        .map_err(|err| JogError::Io { path: path.to_path_buf(), source: err.error })?;
    Ok(())
}

fn write_output(contents: &str, output_path: Option<&Path>) -> Result<()> {
    output_path.map_or_else(
        || {
            io::stdout()
                .write_all(contents.as_bytes())
                .map_err(|source| JogError::Io { path: PathBuf::from("<stdout>"), source })
        },
        |path| atomic_write(path, contents),
    )
}
