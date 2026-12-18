use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::music::{beat_to_seconds, AudioEffect, Beat, Bus};
use crate::source::SourceLocation;

pub(super) fn resolve_asset(project_root: &Path, source: &str) -> PathBuf {
    let path = Path::new(source);
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        project_root.join(path)
    }
}

pub(super) fn source_suffix(source: &Option<SourceLocation>, project_root: &Path) -> String {
    source
        .as_ref()
        .map(|location| location.suffix(project_root))
        .unwrap_or_default()
}

pub(super) fn asset_context(project_root: &Path, relative: &str, resolved: &Path) -> String {
    format!(
        "`{relative}` (resolved to {}; project root {})",
        resolved.display(),
        project_root.display()
    )
}

pub(super) fn beat_to_frame(beat: Beat, tempo: f64, sample_rate: u32) -> usize {
    let seconds = beat_to_seconds(beat, tempo);
    (seconds * sample_rate as f64).round().max(0.0) as usize
}

pub(super) fn effect_summaries(effects: &[AudioEffect]) -> Vec<String> {
    effects.iter().map(AudioEffect::summary).collect()
}

pub(super) fn bus_names_preview(bus_map: &BTreeMap<String, &Bus>) -> String {
    if bus_map.is_empty() {
        "no user buses".to_string()
    } else {
        bus_map
            .keys()
            .map(|name| format!("`{name}`"))
            .collect::<Vec<_>>()
            .join(", ")
    }
}
