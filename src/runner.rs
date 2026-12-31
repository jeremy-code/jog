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
    pub fn exit_code(&self) -> ExitCode {
        if self.drifted_files.is_empty() {
            ExitCode::SUCCESS
        } else {
            ExitCode::from(EXIT_CODE_CHECK_FAILED)
        }
    }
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

    let targets = discover_files(&options.files)?;
    let cwd = std::env::current_dir().map_err(|source| JogError::Io {
        path: PathBuf::from("."),
        source,
    })?;
    let sandbox_root = (!options.allow_outside_cwd).then_some(cwd);

    let results: Vec<(PathBuf, bool)> = if options.replace || options.check {
        targets
            .par_iter()
            .map(|path| process_file(path, options, sandbox_root.as_deref()))
            .collect::<Result<Vec<_>>>()?
    } else {
        targets
            .iter()
            .map(|path| process_file(path, options, sandbox_root.as_deref()))
            .collect::<Result<Vec<_>>>()?
    };

    let mut drifted_files: Vec<PathBuf> = results
        .into_iter()
        .filter_map(|(path, changed)| changed.then_some(path))
        .collect();
    drifted_files.sort();

    if options.check && !drifted_files.is_empty() {
        for path in &drifted_files {
            eprintln!("jog: {} is out of date", path.display());
        }
    }

    Ok(RunOutcome { drifted_files })
}

fn run_stdin(options: &JogOptions) -> Result<RunOutcome> {
    let mut input = String::new();
    io::stdin()
        .read_to_string(&mut input)
        .map_err(|source| JogError::Io {
            path: PathBuf::from("<stdin>"),
            source,
        })?;

    let cwd = std::env::current_dir().map_err(|source| JogError::Io {
        path: PathBuf::from("."),
        source,
    })?;
    let sandbox_root = (!options.allow_outside_cwd).then(|| cwd.clone());

    let rendered = parser::process_str(&input, "<stdin>", options, || {
        let host = HostContext::new("<stdin>", "<stdout>", cwd.clone(), sandbox_root.clone());
        BoaEngine::new(host)
    })?;

    if options.check {
        let drifted = if rendered == input {
            Vec::new()
        } else {
            vec![PathBuf::from("<stdin>")]
        };
        return Ok(RunOutcome {
            drifted_files: drifted,
        });
    }

    write_output(&rendered, options.output.as_deref())?;
    Ok(RunOutcome::default())
}

fn process_file(
    path: &Path,
    options: &JogOptions,
    sandbox_root: Option<&Path>,
) -> Result<(PathBuf, bool)> {
    let input = std::fs::read_to_string(path).map_err(|source| JogError::Io {
        path: path.to_path_buf(),
        source,
    })?;

    let filename = path.display().to_string();
    let base_dir = path
        .parent()
        .map_or_else(|| PathBuf::from("."), Path::to_path_buf);

    let rendered = parser::process_str(&input, &filename, options, || {
        let host = HostContext::new(
            filename.clone(),
            filename.clone(),
            base_dir.clone(),
            sandbox_root.map(Path::to_path_buf),
        );
        BoaEngine::new(host)
    })?;

    let changed = rendered != input;

    if options.check {
        return Ok((path.to_path_buf(), changed));
    }

    if options.replace {
        if changed {
            atomic_write(path, &rendered)?;
        }
    } else {
        write_output(&rendered, options.output.as_deref())?;
    }

    Ok((path.to_path_buf(), changed))
}

fn discover_files(inputs: &[PathBuf]) -> Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    for input in inputs {
        if input.is_file() {
            files.push(input.clone());
        } else if input.is_dir() {
            for entry in WalkBuilder::new(input).build() {
                let entry = entry.map_err(|err| JogError::Io {
                    path: input.clone(),
                    source: io::Error::other(err),
                })?;
                if entry.file_type().is_some_and(|ft| ft.is_file()) {
                    files.push(entry.into_path());
                }
            }
        } else {
            return Err(JogError::Io {
                path: input.clone(),
                source: io::Error::new(io::ErrorKind::NotFound, "path not found"),
            });
        }
    }
    files.sort();
    Ok(files)
}

fn atomic_write(path: &Path, contents: &str) -> Result<()> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let mut tmp = tempfile::NamedTempFile::new_in(parent).map_err(|source| JogError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    tmp.write_all(contents.as_bytes())
        .map_err(|source| JogError::Io {
            path: path.to_path_buf(),
            source,
        })?;
    tmp.persist(path).map_err(|err| JogError::Io {
        path: path.to_path_buf(),
        source: err.error,
    })?;
    Ok(())
}

fn write_output(contents: &str, output_path: Option<&Path>) -> Result<()> {
    output_path.map_or_else(
        || {
            io::stdout()
                .write_all(contents.as_bytes())
                .map_err(|source| JogError::Io {
                    path: PathBuf::from("<stdout>"),
                    source,
                })
        },
        |path| atomic_write(path, contents),
    )
}
