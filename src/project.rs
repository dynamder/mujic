//! Music project layout: locating `Mujic.toml`, scaffolding new projects, and evaluating
//! `src/main.scm` through the embedded Steel VM.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{anyhow, bail, ensure, Context, Result};

use crate::manifest::{validate_package_name, Manifest};
use crate::music::Session;
use crate::scheme;
use crate::templates;

#[derive(Clone, Debug)]
pub struct LoadedProject {
    pub root: PathBuf,
    pub manifest: Manifest,
    pub session: Session,
}

/// Find the nearest directory at or above `path` that contains `Mujic.toml`.
pub fn locate_root(path: &Path) -> Result<PathBuf> {
    let start = if path.as_os_str().is_empty() {
        Path::new(".")
    } else {
        path
    };
    let absolute = start
        .canonicalize()
        .with_context(|| format!("project path not found: {}", start.display()))?;
    let mut candidate = if absolute.is_file() {
        absolute
            .parent()
            .ok_or_else(|| anyhow!("{} has no parent directory", absolute.display()))?
            .to_path_buf()
    } else {
        absolute
    };

    loop {
        if candidate.join("Mujic.toml").is_file() {
            return Ok(clean_path(candidate));
        }
        match candidate.parent() {
            Some(parent) => candidate = parent.to_path_buf(),
            None => {
                bail!(
                    "could not find Mujic.toml in {} or any parent directory",
                    start.display()
                )
            }
        }
    }
}

/// Resolve the project root and parse its manifest without evaluating Scheme code.
pub fn resolve_project(path: &Path) -> Result<(PathBuf, Manifest)> {
    let root = locate_root(path)?;
    let manifest = Manifest::load(&root.join("Mujic.toml"))?;
    Ok((root, manifest))
}

/// Evaluate `src/main.scm` and call `(main)` for an already resolved project.
pub fn evaluate_project(root: &Path, manifest: &Manifest) -> Result<Session> {
    let entry = root.join("src").join("main.scm");
    ensure!(
        entry.is_file(),
        "music package `{}` is missing its entry file {}",
        manifest.name,
        entry.display()
    );
    scheme::evaluate_entry(&entry)
        .with_context(|| format!("failed to evaluate music package `{}`", manifest.name))
}

/// Resolve, evaluate, and return the full project value.
pub fn load_project(path: &Path) -> Result<LoadedProject> {
    let (root, manifest) = resolve_project(path)?;
    let session = evaluate_project(&root, &manifest)?;
    Ok(LoadedProject {
        root,
        manifest,
        session,
    })
}

/// Compute where `mujic build` writes its WAV: `target/<package>.wav` unless `--out` is given.
pub fn resolve_output(output: Option<&Path>, root: &Path, package_name: &str) -> Result<PathBuf> {
    match output {
        Some(path) if path.is_absolute() => Ok(path.to_path_buf()),
        Some(path) => Ok(std::env::current_dir()
            .context("failed to read current directory")?
            .join(path)),
        None => Ok(root.join("target").join(format!("{package_name}.wav"))),
    }
}

/// Create a new Cargo-shaped music package from the embedded template.
pub fn new_project(path: &Path) -> Result<PathBuf> {
    let directory = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .context("failed to read current directory")?
            .join(path)
    };
    let directory = normalize_lexically(&directory);

    let package_name = directory
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| anyhow!("cannot derive a package name from {}", path.display()))?
        .to_string();
    validate_package_name(&package_name)?;

    if directory.exists() {
        if !directory.is_dir() {
            bail!(
                "{} already exists and is not a directory",
                directory.display()
            );
        }
        let mut entries = fs::read_dir(&directory)
            .with_context(|| format!("failed to inspect {}", directory.display()))?;
        if entries.next().is_some() {
            bail!(
                "destination `{}` already exists and is not empty",
                directory.display()
            );
        }
    }

    fs::create_dir_all(&directory)
        .with_context(|| format!("failed to create {}", directory.display()))?;

    for file in templates::TEXT_FILES {
        let target = directory.join(file.path);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)
                .with_context(|| format!("failed to create {}", parent.display()))?;
        }
        fs::write(&target, templates::render(file.contents, &package_name))
            .with_context(|| format!("failed to write {}", target.display()))?;
    }
    for file in templates::BINARY_FILES {
        let target = directory.join(file.path);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)
                .with_context(|| format!("failed to create {}", parent.display()))?;
        }
        fs::write(&target, file.contents)
            .with_context(|| format!("failed to write {}", target.display()))?;
    }

    Ok(directory)
}

/// Resolve `.` and `..` segments without requiring the final path to exist yet.
fn normalize_lexically(path: &Path) -> PathBuf {
    use std::path::Component;

    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    normalized
}

/// Strip the Windows verbatim prefix (`\\?\D:\...` -> `D:\...`) for nicer messages.
pub fn clean_path(path: PathBuf) -> PathBuf {
    let text = path.to_string_lossy();
    if let Some(stripped) = text.strip_prefix(r"\\?\") {
        if !stripped.starts_with("UNC\\") {
            return PathBuf::from(stripped);
        }
    }
    path
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT_ID: AtomicU64 = AtomicU64::new(0);

    fn temp_workspace(label: &str) -> PathBuf {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "mujic-test-{}-{}-{}",
            std::process::id(),
            label,
            id
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn new_project_creates_the_cargo_shaped_layout() {
        let workspace = temp_workspace("layout");
        let project_dir = workspace.join("night-piece");
        let created = new_project(&project_dir).unwrap();
        assert_eq!(created, project_dir);

        for relative in [
            "Mujic.toml",
            ".gitignore",
            "README.md",
            "src/main.scm",
            "src/lib.scm",
            "src/motifs.scm",
            "src/tracks/lead.scm",
            "src/tracks/bass.scm",
            "src/instruments/soft_piano.scm",
            "src/instruments/synth_bass.scm",
            "src/plan.scm",
            "src/fx/.gitkeep",
            "assets/soundfonts/florestan-subset.sf2",
            "assets/soundfonts/NOTICE.md",
            "assets/samples/.gitkeep",
            "tests/.gitkeep",
            "examples/.gitkeep",
        ] {
            assert!(project_dir.join(relative).is_file(), "missing {relative}");
        }

        let manifest = Manifest::load(&project_dir.join("Mujic.toml")).unwrap();
        assert_eq!(manifest.name, "night-piece");
        let readme = fs::read_to_string(project_dir.join("README.md")).unwrap();
        assert!(readme.contains("night-piece"));
        assert!(!readme.contains("__PACKAGE_NAME__"));

        assert!(new_project(&project_dir).is_err());
        let _ = fs::remove_dir_all(&workspace);
    }

    #[test]
    fn scaffolded_project_evaluates_and_renders_to_target() {
        let workspace = temp_workspace("evaluate");
        let project_dir = workspace.join("night-piece");
        new_project(&project_dir).unwrap();

        let loaded = load_project(&project_dir).unwrap();
        assert_eq!(loaded.manifest.name, "night-piece");
        assert_eq!(loaded.session.tempo, 96.0);
        assert_eq!(loaded.session.buses.len(), 1);
        assert_eq!(loaded.session.tracks.len(), 2);
        assert_eq!(loaded.session.buses[0].name, "music-bus");

        let sample_rate = crate::audio::DEFAULT_SAMPLE_RATE;
        let inspection =
            crate::render::inspect(&loaded.session, &loaded.root, sample_rate).unwrap();
        assert_eq!(inspection.tracks.len(), 2);
        assert!(inspection.tracks.iter().all(|track| track.kind == "midi"));
        assert!(inspection.tracks.iter().all(|track| track.notes > 0));

        let target = resolve_output(None, &loaded.root, &loaded.manifest.name).unwrap();
        assert_eq!(target, project_dir.join("target").join("night-piece.wav"));
        let report = crate::render::render_to_wav(&loaded.session, &loaded.root, &target).unwrap();
        assert!(report.seconds > 5.0);
        assert!(report.peak > 0.02);
        assert!(target.is_file());

        let _ = fs::remove_dir_all(&workspace);
    }
}
