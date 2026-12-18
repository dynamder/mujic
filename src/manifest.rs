//! `Mujic.toml` — the Cargo-like package manifest of a music project.

use std::fs;
use std::path::Path;

use anyhow::{anyhow, bail, Context, Result};
use toml_edit::DocumentMut;

#[derive(Clone, Debug)]
pub struct Manifest {
    pub name: String,
    pub version: String,
    pub description: Option<String>,
}

impl Manifest {
    pub fn load(path: &Path) -> Result<Self> {
        let text = fs::read_to_string(path)
            .with_context(|| format!("failed to read manifest {}", path.display()))?;
        Self::parse(&text, &path.display().to_string())
    }

    pub fn parse(text: &str, source: &str) -> Result<Self> {
        let document: DocumentMut = text
            .parse()
            .with_context(|| format!("failed to parse {source} as TOML"))?;

        let package = document
            .get("package")
            .and_then(|item| item.as_table())
            .ok_or_else(|| anyhow!("{source}: missing [package] table"))?;

        let name = package
            .get("name")
            .and_then(|item| item.as_str())
            .ok_or_else(|| anyhow!("{source}: [package] is missing string field `name`"))?
            .to_string();
        validate_package_name(&name)
            .with_context(|| format!("{source}: invalid [package].name"))?;

        let version = package
            .get("version")
            .and_then(|item| item.as_str())
            .ok_or_else(|| anyhow!("{source}: [package] is missing string field `version`"))?
            .to_string();
        if version.trim().is_empty() {
            bail!("{source}: [package].version must not be empty");
        }

        let description = package
            .get("description")
            .and_then(|item| item.as_str())
            .map(str::to_string);

        if let Some(dependencies) = document.get("dependencies") {
            let table = dependencies
                .as_table()
                .ok_or_else(|| anyhow!("{source}: [dependencies] must be a table"))?;
            if !table.is_empty() {
                let names = table
                    .iter()
                    .map(|(key, _)| format!("`{key}`"))
                    .collect::<Vec<_>>()
                    .join(", ");
                bail!(
                    "{source}: [dependencies] contains {names}, but dependency resolution is not wired into this prototype yet; remove them for now"
                );
            }
        }

        Ok(Self {
            name,
            version,
            description,
        })
    }
}

/// Package names follow the same practical rules as Cargo package names:
/// ASCII letters, digits, `-` and `_`, starting with a letter.
pub fn validate_package_name(name: &str) -> Result<()> {
    if name.is_empty() {
        bail!("package name must not be empty");
    }
    if name.len() > 64 {
        bail!("package name `{name}` is too long (max 64 characters)");
    }
    let mut chars = name.chars();
    let first = chars.next().expect("non-empty name");
    if !first.is_ascii_alphabetic() {
        bail!("package name `{name}` must start with an ASCII letter");
    }
    if !name
        .chars()
        .all(|character| character.is_ascii_alphanumeric() || character == '-' || character == '_')
    {
        bail!("package name `{name}` may only contain ASCII letters, digits, `-` and `_`");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_the_generated_manifest_shape() {
        let manifest = Manifest::parse(
            r#"
[package]
name = "nocturne-no-1"
version = "0.1.0"
description = "A piece"

[dependencies]
"#,
            "Mujic.toml",
        )
        .unwrap();
        assert_eq!(manifest.name, "nocturne-no-1");
        assert_eq!(manifest.version, "0.1.0");
        assert_eq!(manifest.description.as_deref(), Some("A piece"));
    }

    #[test]
    fn rejects_unknown_dependencies_for_now() {
        let error = Manifest::parse(
            r#"
[package]
name = "song"
version = "0.1.0"

[dependencies]
soft-epiano = { path = "../soft-epiano" }
"#,
            "Mujic.toml",
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("not wired"), "{error}");
    }

    #[test]
    fn validates_package_names() {
        assert!(validate_package_name("nocturne-no-1").is_ok());
        assert!(validate_package_name("Nocturne_01").is_ok());
        assert!(validate_package_name("1song").is_err());
        assert!(validate_package_name("my song").is_err());
        assert!(validate_package_name("").is_err());
    }
}
