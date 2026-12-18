//! Source provenance for music values created by the Scheme front end.
//!
//! The Scheme prelude passes `(current-function-span)` to constructors in the core. Those
//! raw spans are stored on values and resolved to `path:line:column` with the Steel engine's
//! own source table after evaluation, so render/validation errors can point back at the
//! definition without introducing any hidden project state.

use std::path::{Component, Path, PathBuf};

use steel::parser::parser::SourceId;
use steel::parser::span::Span;
use steel::rvals::SteelVal;
use steel::steel_vm::engine::Engine;

use crate::music::{Session, SoundSource, TrackKind};

/// Raw byte span in a Steel source file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceSpan {
    pub start: u32,
    pub end: u32,
    pub source_id: Option<u32>,
}

/// A source span plus, once resolved, its file and 1-based line/column.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceLocation {
    pub span: SourceSpan,
    pub file: Option<String>,
    pub line: Option<usize>,
    pub column: Option<usize>,
}

impl SourceLocation {
    pub fn from_span(span: SourceSpan) -> Self {
        Self {
            span,
            file: None,
            line: None,
            column: None,
        }
    }

    /// Resolve through the Steel engine's source registry. Unknown source ids (for example
    /// raw snippets without a path) stay unresolved but harmless.
    pub fn resolve(&mut self, engine: &Engine) {
        if self.file.is_some() {
            return;
        }
        let Some(source_id) = self.span.source_id else {
            return;
        };
        let source_id = SourceId(source_id);
        let Some(path) = engine.get_path_for_source_id(&source_id) else {
            return;
        };
        let Some(source) = engine.get_source(&source_id) else {
            return;
        };

        let text: &str = source.as_ref();
        let mut start = (self.span.start as usize).min(text.len());
        while start > 0 && !text.is_char_boundary(start) {
            start -= 1;
        }
        let prefix = &text[..start];
        let line = prefix.bytes().filter(|byte| *byte == b'\n').count() + 1;
        let line_start = prefix.rfind('\n').map(|index| index + 1).unwrap_or(0);
        let column = text[line_start..start].chars().count() + 1;

        self.file = Some(normalize_path(path));
        self.line = Some(line);
        self.column = Some(column);
    }

    /// Human-readable `path:line:column`, relative to the project root when possible.
    pub fn display(&self, project_root: Option<&Path>) -> Option<String> {
        let file = self.file.as_ref()?;
        let line = self.line?;
        let column = self.column?;
        Some(format!(
            "{}:{line}:{column}",
            display_path(file, project_root)
        ))
    }

    /// Diagnostic suffix such as ` (at src/tracks/lead.scm:12:3)`.
    pub fn suffix(&self, project_root: &Path) -> String {
        match self.display(Some(project_root)) {
            Some(location) => format!(" (at {location})"),
            None => String::new(),
        }
    }
}

/// Diagnostic suffix for an optional source location, or an empty string when absent.
pub fn source_suffix(source: &Option<SourceLocation>, project_root: &Path) -> String {
    source
        .as_ref()
        .map(|location| location.suffix(project_root))
        .unwrap_or_default()
}

/// Extract the raw span and a storable location from the Scheme value passed by the prelude.
/// `#f` / void (or malformed values from internal calls) mean "no source information".
pub fn parse_source_arg(value: &SteelVal) -> (Option<Span>, Option<SourceLocation>) {
    let Some(fields) = sequence_items(value) else {
        return (None, None);
    };
    if fields.len() != 3 {
        return (None, None);
    }
    let (Some(start), Some(end)) = (unsigned_u32(&fields[0]), unsigned_u32(&fields[1])) else {
        return (None, None);
    };
    if end < start {
        return (None, None);
    }
    let source_id = match &fields[2] {
        SteelVal::IntV(number) if *number >= 0 && *number <= u32::MAX as isize => {
            Some(*number as u32)
        }
        SteelVal::IntV(_) => None,
        SteelVal::BoolV(false) | SteelVal::Void => None,
        SteelVal::NumV(number)
            if number.is_finite()
                && *number >= 0.0
                && number.fract() == 0.0
                && *number <= u32::MAX as f64 =>
        {
            Some(*number as u32)
        }
        _ => None,
    };
    let span = Span::new(start, end, source_id.map(SourceId));
    let location = SourceLocation::from_span(SourceSpan {
        start,
        end,
        source_id,
    });
    (Some(span), Some(location))
}

/// Resolve every stored source location reachable from a session value.
pub fn resolve_session_sources(session: &mut Session, engine: &Engine) {
    resolve_opt(&mut session.source, engine);
    for bus in &mut session.buses {
        resolve_opt(&mut bus.source, engine);
    }
    for track in &mut session.tracks {
        resolve_opt(&mut track.source, engine);
        match &mut track.kind {
            TrackKind::Midi { source, clips } => {
                match source {
                    SoundSource::SoundFont(source) => resolve_opt(&mut source.source, engine),
                    SoundSource::Vst(source) => resolve_opt(&mut source.source, engine),
                }
                for clip in clips {
                    resolve_opt(&mut clip.source, engine);
                }
            }
            TrackKind::Audio { clips } => {
                for clip in clips {
                    resolve_opt(&mut clip.source_location, engine);
                }
            }
        }
    }
}

fn resolve_opt(location: &mut Option<SourceLocation>, engine: &Engine) {
    if let Some(location) = location {
        location.resolve(engine);
    }
}

fn sequence_items(value: &SteelVal) -> Option<Vec<SteelVal>> {
    match value {
        SteelVal::ListV(list) => Some(list.into_iter().cloned().collect()),
        SteelVal::VectorV(vector) => Some(vector.iter().cloned().collect()),
        SteelVal::Pair(_) => {
            let mut items = Vec::new();
            let mut current = value.clone();
            loop {
                match current {
                    SteelVal::Pair(pair) => {
                        items.push(pair.car());
                        current = pair.cdr();
                    }
                    SteelVal::ListV(list) => {
                        items.extend(list);
                        break;
                    }
                    _ => return None,
                }
            }
            Some(items)
        }
        _ => None,
    }
}

fn unsigned_u32(value: &SteelVal) -> Option<u32> {
    match value {
        SteelVal::IntV(number) if *number >= 0 && *number <= u32::MAX as isize => {
            Some(*number as u32)
        }
        SteelVal::NumV(number)
            if number.is_finite()
                && *number >= 0.0
                && number.fract() == 0.0
                && *number <= u32::MAX as f64 =>
        {
            Some(*number as u32)
        }
        _ => None,
    }
}

fn normalize_path(path: PathBuf) -> String {
    let text = path.to_string_lossy();
    if let Some(stripped) = text.strip_prefix(r"\\?\") {
        if !stripped.starts_with("UNC\\") {
            return stripped.to_string();
        }
    }
    text.into_owned()
}

fn display_path(file: &str, project_root: Option<&Path>) -> String {
    if let Some(root) = project_root {
        let root_clean = normalize_path(root.to_path_buf());
        let file_clean = normalize_path(PathBuf::from(file));
        let root_path = Path::new(&root_clean);
        let file_path = Path::new(&file_clean);
        if let Ok(relative) = file_path.strip_prefix(root_path) {
            return path_with_forward_slashes(relative);
        }
    }
    file.replace('\\', "/")
}

fn path_with_forward_slashes(path: &Path) -> String {
    let mut parts = Vec::new();
    for component in path.components() {
        if let Component::Normal(part) = component {
            parts.push(part.to_string_lossy().into_owned());
        }
    }
    parts.join("/")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_valid_and_missing_spans() {
        let span =
            SteelVal::ListV(vec![SteelVal::IntV(10), SteelVal::IntV(20), SteelVal::IntV(3)].into());
        let (raw, location) = parse_source_arg(&span);
        assert!(raw.is_some());
        let location = location.unwrap();
        assert_eq!(location.span.start, 10);
        assert_eq!(location.span.end, 20);
        assert_eq!(location.span.source_id, Some(3));

        assert!(parse_source_arg(&SteelVal::BoolV(false)).0.is_none());
        assert!(parse_source_arg(&SteelVal::Void).0.is_none());
        let none_source = SteelVal::ListV(
            vec![SteelVal::IntV(0), SteelVal::IntV(4), SteelVal::BoolV(false)].into(),
        );
        let (_, location) = parse_source_arg(&none_source);
        assert_eq!(location.unwrap().span.source_id, None);
    }

    #[test]
    fn displays_relative_source_locations() {
        let location = SourceLocation {
            span: SourceSpan {
                start: 0,
                end: 1,
                source_id: Some(3),
            },
            file: Some("D:/project/src/main.scm".to_string()),
            line: Some(3),
            column: Some(5),
        };
        assert_eq!(
            location.display(Some(Path::new("D:/project"))).as_deref(),
            Some("src/main.scm:3:5")
        );
        assert_eq!(
            location.suffix(Path::new("D:/project")),
            " (at src/main.scm:3:5)"
        );
    }
}
