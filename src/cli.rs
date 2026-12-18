//! Command-line interface: mujic new, check, build, play, watch, analyze and align.

use std::path::PathBuf;

use anyhow::Result;
use clap::{Parser, Subcommand};

mod analyze;
mod commands;
mod report;

use analyze::{command_align, command_analyze};
use commands::{command_build, command_check, command_new, command_play, command_watch};

#[derive(Parser)]
#[command(
    name = "mujic",
    version,
    about = "A Cargo-shaped music project tool with a Scheme front end and a Rust DAW-style offline engine",
    arg_required_else_help = true
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Create a new music package with a Cargo-like layout
    New {
        /// Directory to create (the last path component becomes the package name)
        path: PathBuf,
    },
    /// Evaluate and validate a music package without rendering audio
    Check {
        /// Project directory (or a directory inside the project)
        #[arg(default_value = ".")]
        path: PathBuf,
    },
    /// Render a music package offline to target/<package>.wav
    Build {
        /// Project directory (or a directory inside the project)
        #[arg(default_value = ".")]
        path: PathBuf,
        /// Write the WAV to this path instead of target/<package>.wav
        #[arg(short, long, value_name = "FILE")]
        out: Option<PathBuf>,
        /// Start rendering the output window at SECONDS (still processes earlier effects/state)
        #[arg(long, value_name = "SECONDS")]
        from: Option<f64>,
        /// Length of the rendered output window in seconds
        #[arg(long, value_name = "SECONDS")]
        duration: Option<f64>,
    },
    /// Build a music package and open the WAV with the system audio player
    Play {
        /// Project directory (or a directory inside the project)
        #[arg(default_value = ".")]
        path: PathBuf,
        /// Play a preview starting at SECONDS (writes target/<package>.preview.wav)
        #[arg(long, value_name = "SECONDS")]
        from: Option<f64>,
        /// Preview length in seconds
        #[arg(long, value_name = "SECONDS")]
        duration: Option<f64>,
    },
    /// Watch project files and rebuild a preview when Scheme sources or assets change
    Watch {
        /// Project directory (or a directory inside the project)
        #[arg(default_value = ".")]
        path: PathBuf,
        /// Preview window start in seconds
        #[arg(long, value_name = "SECONDS")]
        from: Option<f64>,
        /// Preview window length in seconds
        #[arg(long, value_name = "SECONDS")]
        duration: Option<f64>,
        /// Polling interval in milliseconds
        #[arg(long, default_value_t = 500, value_name = "MS")]
        interval_ms: u64,
        /// Render once and exit instead of polling
        #[arg(long)]
        once: bool,
    },
    /// Analyze audio files (levels, dynamics, stereo width and long-term spectrum)
    Analyze {
        /// Audio files to analyze; with several files the first is used as reference
        #[arg(required = true, value_name = "AUDIO")]
        files: Vec<PathBuf>,
        /// Print machine-readable JSON instead of human-readable output
        #[arg(long)]
        json: bool,
    },
    /// Locate an excerpt render inside a longer reference recording via chroma correlation
    Align {
        /// Full reference recording
        reference: PathBuf,
        /// Excerpt render to locate
        excerpt: PathBuf,
        /// Only use the first SECONDS of the excerpt (for example the score span without tail)
        #[arg(long, value_name = "SECONDS")]
        excerpt_seconds: Option<f64>,
        /// Excerpt tempo in BPM, used to report the reference performance tempo
        #[arg(long, value_name = "BPM")]
        excerpt_bpm: Option<f64>,
        /// Print machine-readable JSON instead of human-readable output
        #[arg(long)]
        json: bool,
    },
}

pub fn run() -> Result<()> {
    let cli = Cli::parse();
    match cli.command {
        Commands::New { path } => command_new(&path),
        Commands::Check { path } => command_check(&path),
        Commands::Build {
            path,
            out,
            from,
            duration,
        } => command_build(&path, out.as_deref(), from, duration).map(|_| ()),
        Commands::Play {
            path,
            from,
            duration,
        } => command_play(&path, from, duration),
        Commands::Watch {
            path,
            from,
            duration,
            interval_ms,
            once,
        } => command_watch(&path, from, duration, interval_ms, once),
        Commands::Analyze { files, json } => command_analyze(&files, json),
        Commands::Align {
            reference,
            excerpt,
            excerpt_seconds,
            excerpt_bpm,
            json,
        } => command_align(&reference, &excerpt, excerpt_seconds, excerpt_bpm, json),
    }
}
