//! Embedded `mujic new` project template. Files are compiled into the binary so the CLI works
//! without needing the repository checked out next to it.

pub struct TextTemplate {
    pub path: &'static str,
    pub contents: &'static str,
}

pub struct BinaryTemplate {
    pub path: &'static str,
    pub contents: &'static [u8],
}

pub const PACKAGE_NAME_PLACEHOLDER: &str = "__PACKAGE_NAME__";

pub const TEXT_FILES: &[TextTemplate] = &[
    TextTemplate {
        path: "Mujic.toml",
        contents: include_str!("../templates/project/Mujic.toml"),
    },
    TextTemplate {
        path: ".gitignore",
        contents: include_str!("../templates/project/.gitignore"),
    },
    TextTemplate {
        path: "README.md",
        contents: include_str!("../templates/project/README.md"),
    },
    TextTemplate {
        path: "src/main.scm",
        contents: include_str!("../templates/project/src/main.scm"),
    },
    TextTemplate {
        path: "src/lib.scm",
        contents: include_str!("../templates/project/src/lib.scm"),
    },
    TextTemplate {
        path: "src/motifs.scm",
        contents: include_str!("../templates/project/src/motifs.scm"),
    },
    TextTemplate {
        path: "src/tracks/lead.scm",
        contents: include_str!("../templates/project/src/tracks/lead.scm"),
    },
    TextTemplate {
        path: "src/tracks/bass.scm",
        contents: include_str!("../templates/project/src/tracks/bass.scm"),
    },
    TextTemplate {
        path: "src/instruments/soft_piano.scm",
        contents: include_str!("../templates/project/src/instruments/soft_piano.scm"),
    },
    TextTemplate {
        path: "src/instruments/synth_bass.scm",
        contents: include_str!("../templates/project/src/instruments/synth_bass.scm"),
    },
    TextTemplate {
        path: "src/plan.scm",
        contents: include_str!("../templates/project/src/plan.scm"),
    },
    TextTemplate {
        path: "assets/soundfonts/NOTICE.md",
        contents: include_str!("../templates/project/assets/soundfonts/NOTICE.md"),
    },
    TextTemplate {
        path: "assets/samples/.gitkeep",
        contents: include_str!("../templates/project/assets/samples/.gitkeep"),
    },
    TextTemplate {
        path: "src/fx/.gitkeep",
        contents: include_str!("../templates/project/src/fx/.gitkeep"),
    },
    TextTemplate {
        path: "tests/.gitkeep",
        contents: include_str!("../templates/project/tests/.gitkeep"),
    },
    TextTemplate {
        path: "examples/.gitkeep",
        contents: include_str!("../templates/project/examples/.gitkeep"),
    },
];

pub const BINARY_FILES: &[BinaryTemplate] = &[BinaryTemplate {
    path: "assets/soundfonts/florestan-subset.sf2",
    contents: include_bytes!("../templates/project/assets/soundfonts/florestan-subset.sf2"),
}];

/// Render a template file, substituting the package name placeholder.
pub fn render(contents: &str, package_name: &str) -> String {
    contents.replace(PACKAGE_NAME_PLACEHOLDER, package_name)
}
