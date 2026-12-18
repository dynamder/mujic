//! mujic — a Cargo-shaped music project tool with a Scheme front end and a Rust DAW-like
//! offline rendering engine (SoundFont + fundsp effects + hound/rubato audio I/O).

pub mod align;
pub mod analyze;
pub mod audio;
pub mod automation;
pub mod cli;
pub mod effects;
pub mod manifest;
pub mod music;
pub mod prelude;
pub mod primitives;
pub mod project;
pub mod render;
pub mod scheme;
pub mod soundfont;
pub mod source;
pub mod templates;
pub mod vst;
pub mod watch;
