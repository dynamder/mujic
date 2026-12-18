//! Rust-implemented Scheme primitives for the DAW-shaped music model.
//!
//! All value construction and validation lives here. The Scheme prelude only wraps these
//! functions with ergonomic, higher-order signatures. Primitives are grouped by domain in
//! submodules and registered through the root register function.

use steel::steel_vm::engine::Engine;

mod automation;
mod clip;
mod convert;
mod effect;
mod event;
mod pattern;
mod routing;
mod source;

/// Register every Rust primitive into a fresh Steel engine.
pub fn register(engine: &mut Engine) {
    pattern::register(engine);
    clip::register(engine);
    source::register(engine);
    effect::register(engine);
    routing::register(engine);
    automation::register(engine);
}
