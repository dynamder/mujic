//! Steel VM setup and project entry-point evaluation.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{anyhow, Context, Result};
use steel::rerrs::SteelErr;
use steel::rvals::FromSteelVal;
use steel::steel_vm::engine::Engine;

use crate::music::Session;
use crate::prelude::PRELUDE;
use crate::primitives;

/// Evaluate `src/main.scm`, call `(main)`, and require it to return a `Session`.
pub fn evaluate_entry(entry: &Path) -> Result<Session> {
    let entry_path = clean_path(
        entry
            .canonicalize()
            .with_context(|| format!("entry file not found: {}", entry.display()))?,
    );
    let source = fs::read_to_string(&entry_path)
        .with_context(|| format!("failed to read entry file {}", entry_path.display()))?;

    let mut engine = Engine::new();
    primitives::register(&mut engine);
    load_prelude(&mut engine)?;

    run_steel(
        &mut engine,
        source,
        entry_path.clone(),
        &format!("evaluating {}", display_path(&entry_path)),
    )?;

    let main_value = engine.extract_value("main").map_err(|error| {
        steel_error(
            &engine,
            error,
            "src/main.scm must define (main), which returns a session value",
        )
    })?;

    let result = engine
        .call_function_with_args(main_value, Vec::new())
        .map_err(|error| steel_error(&engine, error, "calling (main)"))?;

    let mut session = Session::from_steelval(&result).map_err(|_| {
        anyhow!(
            "(main) must return a session built with `(session ...)`, but it returned `{}`",
            describe_value(&result)
        )
    })?;
    crate::source::resolve_session_sources(&mut session, &engine);
    Ok(session)
}

/// Standalone entry point for raw Scheme snippets; used by tests and future tooling.
pub fn evaluate_source(source: &str) -> Result<Session> {
    let mut engine = Engine::new();
    primitives::register(&mut engine);
    load_prelude(&mut engine)?;
    if let Err(error) = engine.compile_and_run_raw_program(source.to_string()) {
        return Err(steel_error(&engine, error, "evaluating snippet"));
    }
    let main_value = engine
        .extract_value("main")
        .map_err(|error| steel_error(&engine, error, "snippet must define (main)"))?;
    let result = engine
        .call_function_with_args(main_value, Vec::new())
        .map_err(|error| steel_error(&engine, error, "calling (main)"))?;
    let mut session = Session::from_steelval(&result).map_err(|_| {
        anyhow!(
            "(main) must return a session built with `(session ...)`, but it returned `{}`",
            describe_value(&result)
        )
    })?;
    crate::source::resolve_session_sources(&mut session, &engine);
    Ok(session)
}

fn load_prelude(engine: &mut Engine) -> Result<()> {
    let prelude = format!("{PRELUDE}\n{}", crate::prelude::pitch_bindings());
    if let Err(error) = engine.compile_and_run_raw_program(prelude) {
        return Err(steel_error(engine, error, "loading mujic prelude"));
    }
    Ok(())
}

fn run_steel(
    engine: &mut Engine,
    source: impl AsRef<str> + Into<std::borrow::Cow<'static, str>>,
    path: PathBuf,
    context: &str,
) -> Result<()> {
    engine
        .compile_and_run_raw_program_with_path(source, path)
        .map(|_| ())
        .map_err(|error| steel_error(engine, error, context))
}

fn steel_error(engine: &Engine, error: SteelErr, context: &str) -> anyhow::Error {
    let fallback = format!("{context}: {error}");
    match engine.raise_error_to_string(error) {
        Some(formatted) if !formatted.trim().is_empty() => anyhow!("{context}:\n{formatted}"),
        _ => anyhow!(fallback),
    }
}

fn describe_value(value: &steel::SteelVal) -> String {
    let rendered = value.to_string();
    if rendered.chars().count() > 80 {
        format!("{}...", rendered.chars().take(80).collect::<String>())
    } else {
        rendered
    }
}

/// Strip the Windows verbatim prefix so module paths and messages look like normal paths.
fn clean_path(path: PathBuf) -> PathBuf {
    let text = path.to_string_lossy();
    if let Some(stripped) = text.strip_prefix(r"\\?\") {
        if !stripped.starts_with("UNC\\") {
            return PathBuf::from(stripped);
        }
    }
    path
}

fn display_path(path: &Path) -> String {
    path.display().to_string()
}
