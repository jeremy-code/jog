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
enum InputTarget {
    Stdin,
    File { path: PathBuf, from_dir: bool },
}

impl InputTarget {
    fn report_path(&self) -> PathBuf {
        match self {
            Self::Stdin => PathBuf::from("<stdin>"),
            Self::File { path, .. } => path.clone(),
        }
    }

    fn base_dir(&self, cwd: &Path) -> PathBuf {
        match self {
            Self::Stdin => cwd.to_path_buf(),
            Self::File { path, .. } => {
                path.parent().map_or_else(|| PathBuf::from("."), Path::to_path_buf)
            }
        }
    }

    fn out_file(&self, filename: &str, options: &JogOptions) -> String {
        if let Some(ref out_path) = options.output {
            return out_path.display().to_string();
        }
        match self {
            Self::File { .. } if options.replace || options.check => filename.to_owned(),
            _ => "<stdout>".to_owned(),
        }
    }
}

/// Executes `jog` according to `options`.
///
/// # Errors
/// Returns I/O, parse, checksum, or JavaScript execution errors.
pub fn run(options: &JogOptions) -> Result<RunOutcome> {
    let stdin_path = PathBuf::from("-");
    let paths =
        if options.files.is_empty() { std::slice::from_ref(&stdin_path) } else { &options.files };

    let has_stdin = paths.iter().any(|path| path.as_os_str() == "-");
    if options.replace && has_stdin {
        return Err(JogError::InvalidOption(
            "-r/--replace cannot be used with stdin (`-`)".to_owned(),
        ));
    }

    let file_paths = paths
        .iter()
        .map(PathBuf::as_path)
        .filter(|path| path.as_os_str() != "-")
        .collect::<Vec<_>>();

    for &path in &file_paths {
        if !path.exists() {
            return Err(JogError::from_io_error(
                io::Error::new(io::ErrorKind::NotFound, "path not found"),
                path.to_path_buf(),
            ));
        }
    }

    if options.output.is_some() {
        if paths.len() > 1 {
            return Err(JogError::InvalidOption(
                "-o/--output can only be used with a single input file or stdin".to_owned(),
            ));
        }
        if file_paths.iter().any(|path| path.is_dir()) {
            return Err(JogError::InvalidOption(
                "-o/--output cannot be used with directory inputs".to_owned(),
            ));
        }
    }

    let cwd = std::env::current_dir()
        .map_err(|source| JogError::from_io_error(source, PathBuf::from(".")))?;
    let sandbox_root = (!options.allow_outside_cwd)
        .then(|| std::fs::canonicalize(&cwd).unwrap_or_else(|_| cwd.clone()));

    let targets = has_stdin
        .then_some(Ok(InputTarget::Stdin))
        .into_iter()
        .chain(walk_files(&file_paths, options));

    if !options.replace && !options.check {
        for target in targets {
            process_target(&target?, options, &cwd, sandbox_root.as_deref())?;
        }
        return Ok(RunOutcome::default());
    }

    let mut drifted_files: Vec<PathBuf> = targets
        .par_bridge()
        .map(|target| process_target(&target?, options, &cwd, sandbox_root.as_deref()))
        .filter_map(|res| match res {
            Ok((path, true)) if options.check => Some(Ok(path)),
            Ok(_) => None,
            Err(err) => Some(Err(err)),
        })
        .collect::<Result<Vec<_>>>()?;

    if !options.check {
        return Ok(RunOutcome::default());
    }

    drifted_files.sort();
    for path in &drifted_files {
        eprintln!("jog: {} is out of date", path.display());
    }

    Ok(RunOutcome { drifted_files })
}

fn read_target(target: &InputTarget) -> Result<Option<String>> {
    match target {
        InputTarget::Stdin => {
            let mut buf = String::new();
            io::stdin()
                .read_to_string(&mut buf)
                .map_err(|source| JogError::from_io_error(source, PathBuf::from("<stdin>")))?;
            Ok(Some(buf))
        }
        InputTarget::File { path, from_dir } => {
            let bytes = std::fs::read(path)
                .map_err(|source| JogError::from_io_error(source, path.clone()))?;
            match String::from_utf8(bytes) {
                Ok(text) => Ok(Some(text)),
                Err(_) if *from_dir => Ok(None),
                Err(err) => Err(JogError::from_io_error(
                    io::Error::new(io::ErrorKind::InvalidData, err),
                    PathBuf::from("<stdin>"),
                )),
            }
        }
    }
}

fn process_target(
    target: &InputTarget,
    options: &JogOptions,
    cwd: &Path,
    sandbox_root: Option<&Path>,
) -> Result<(PathBuf, bool)> {
    let report_path = target.report_path();
    let Some(input) = read_target(target)? else {
        return Ok((report_path, false));
    };

    let filename = report_path.display().to_string();
    let base_dir = target.base_dir(cwd);
    let out_file = target.out_file(&filename, options);

    let rendered = parser::process_str(&input, &filename, options, || {
        let host = HostContext::new(
            filename.clone(),
            out_file.clone(),
            base_dir.clone(),
            sandbox_root.map(Path::to_path_buf),
        );
        BoaEngine::new(host)
    })?;

    let changed = matches!(&rendered, Cow::Owned(out) if out != &input);

    if options.check {
        return Ok((report_path, changed));
    }

    if options.replace {
        if changed && let InputTarget::File { path, .. } = target {
            write_output(&rendered, Some(path))?;
        }
    } else {
        write_output(&rendered, options.output.as_deref())?;
    }

    Ok((report_path, changed))
}

fn walk_files<'a>(
    paths: &'a [&'a Path],
    options: &'a JogOptions,
) -> impl Iterator<Item = Result<InputTarget>> + Send + 'a {
    // Only deduplicate when multiple roots are passed; a single non-symlink walk is unique.
    let mut seen = (paths.len() > 1).then(HashSet::new);
    let walk = paths.split_first().map(|(&first, rest)| {
        let mut builder = WalkBuilder::new(first);
        for &path in rest {
            builder.add(path);
        }
        builder
            .hidden(!options.hidden)
            .ignore(!options.no_ignore)
            .git_ignore(!options.no_ignore)
            .git_global(!options.no_ignore)
            .git_exclude(!options.no_ignore)
            .filter_entry(|entry| entry.file_name() != ".git");
        if !options.replace && !options.check {
            builder.sort_by_file_name(Ord::cmp);
        }
        builder.build()
    });

    walk.into_iter().flatten().filter_map(move |entry| {
        let entry = match entry {
            Ok(entry) => entry,
            Err(err) => {
                return Some(Err(JogError::from_io_error(
                    io::Error::other(err),
                    PathBuf::from("."),
                )));
            }
        };
        if !entry.file_type().is_some_and(|file_type| file_type.is_file()) {
            return None;
        }
        let path = entry.into_path();

        if let Some(ref mut seen) = seen
            && !seen.insert(std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone()))
        {
            return None;
        }
        let from_dir = !paths.iter().any(|&p| p == path);
        Some(Ok(InputTarget::File { path, from_dir }))
    })
}

fn write_atomic(path: &Path, contents: &str) -> io::Result<()> {
    let parent =
        path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
    let prev_permissions = std::fs::metadata(path).ok().map(|meta| meta.permissions());
    let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
    if let Some(perms) = prev_permissions {
        tmp.as_file().set_permissions(perms)?;
    }
    tmp.write_all(contents.as_bytes())?;
    tmp.persist(path).map_err(|err| err.error)?;
    Ok(())
}

fn write_output(contents: &str, output_path: Option<&Path>) -> Result<()> {
    match output_path {
        Some(path) => write_atomic(path, contents)
            .map_err(|source| JogError::from_io_error(source, path.to_path_buf())),
        None => io::stdout()
            .write_all(contents.as_bytes())
            .map_err(|source| JogError::from_io_error(source, PathBuf::from("<stdout>"))),
    }
}
