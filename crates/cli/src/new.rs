use std::ffi::OsString;
use std::fs;
use std::path::Path;

use craft_plugin::{API, MANIFEST_FILE};
use craft_plugin_host::testing::Picture;

use crate::args::Flags;
use crate::pin::KIT_URL;
use crate::{Result, USAGE, kit};

const CARGO: &str = r#"[package]
name = "{{name}}"
version = "0.1.0"
edition = "2024"
license = "MIT OR Apache-2.0"
publish = false

[lib]
crate-type = ["cdylib"]

[dependencies]
craft-plugin = { git = "{{kit}}", rev = "{{rev}}" }
{{testing}}
[workspace]
"#;

/// What a template with its own tests adds to `Cargo.toml`.
const TESTING: &str = r#"
[dev-dependencies]
craft-plugin-host = { git = "{{kit}}", rev = "{{rev}}", features = ["testing"] }

[profile.release]
opt-level = 3
lto = true
panic = "abort"
"#;

const TINT: &str = r#"use craft_plugin::prelude::*;

params! {
    struct Settings {
        amount: f64 = percent("Amount", 100.0),
        tint: [f32; 4] = color("Tint", [1.0, 0.55, 0.25, 1.0]),
    }
}

struct Tint;

impl Effect for Tint {
    fn spec(&self) -> EffectSpec {
        EffectSpec::new("{{name}}", "{{title}}", "Color Correction").params(Settings::params())
    }

    fn layout(&self, _cx: &Cx) -> Layout {
        Layout::pointwise()
    }

    fn render(&self, cx: &Cx, frame: &mut Frame) -> Result<()> {
        let settings = Settings::read(cx);
        let mix = (settings.amount / 100.0) as f32;
        let gain = settings.tint.map(|tint| 1.0 + (tint - 1.0) * mix);
        frame.map(|[r, g, b, a]| [r * gain[0], g * gain[1], b * gain[2], a]);
        Ok(())
    }
}

fn plugin() -> Plugin {
    Plugin::new().effect(Tint)
}

craft_plugin::export!(plugin);
"#;

const DATA_MANIFEST: &str = include_str!("../templates/data-plugin.json");
const DATA_LUT: &str = include_str!("../templates/warm.cube");

/// The start of every id `craft-ext new` writes; the author replaces it with their own.
pub(crate) const PLACEHOLDER_ID: &str = "com.example.";

struct Code {
    lib: &'static str,
    description: &'static str,
    permissions: &'static [&'static str],
}

enum Template {
    /// A tint effect with one `check` fixture.
    Effect,
    /// Code with its own tests.
    Tested(Code),
    Data,
}

const TEMPLATES: &str = "effect, gpu-effect, panel, tool, task, data";
const READS_AND_WRITES: &[&str] = &["document.read", "document.write"];

fn template(name: &str) -> Result<Template> {
    let tested = |lib, description, permissions| Ok(Template::Tested(Code { lib, description, permissions }));
    match name {
        "effect" => Ok(Template::Effect),
        "data" => Ok(Template::Data),
        "gpu-effect" => tested(include_str!("../templates/gpu-effect.rs"), "Tints the layer with a GPU kernel and the same pass on the CPU.", &[]),
        "panel" => tested(include_str!("../templates/panel.rs"), "A panel that keeps a count with the project.", READS_AND_WRITES),
        "tool" => tested(include_str!("../templates/tool.rs"), "A viewer tool that keeps a pin where you click.", READS_AND_WRITES),
        "task" => tested(
            include_str!("../templates/task.rs"),
            "Measures the brightness of the picture in a background task with progress.",
            &["document.read"],
        ),
        other => Err(format!("`--template {other}` is not a template; pick one of {TEMPLATES}").into()),
    }
}

pub(crate) fn run(args: &[OsString]) -> Result<()> {
    let flags = Flags::parse(args, &["--template", kit::CHECKOUT], &[kit::WAIVE])?;
    let name = flags.directory.to_str().ok_or("plugin names must be valid UTF-8")?;
    if name == "." {
        return Err(USAGE.into());
    }
    if name.len() > 40
        || !name.starts_with(|c: char| c.is_ascii_lowercase())
        || name.split('-').any(str::is_empty)
        || !name.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
    {
        return Err("use a name of up to 40 lowercase letters, digits and single hyphens, starting with a letter".into());
    }
    let template = template(flags.one("--template")?.unwrap_or("effect"))?;
    let title = name.split('-').map(|word| word[..1].to_ascii_uppercase() + &word[1..]).collect::<Vec<_>>().join(" ");
    let fill = |text: &str| {
        let text = text.replace("{{name}}", name).replace("{{snake}}", &name.replace('-', "_")).replace("{{title}}", &title);
        text.replace("{{kit}}", KIT_URL).replace("{{rev}}", env!("CRAFT_EXT_REV"))
    };
    let manifest = |description: &str, permissions: &[&str]| -> Result<String> {
        let mut manifest = serde_json::json!({
            "api": API,
            "id": format!("{PLACEHOLDER_ID}{name}"),
            "name": title,
            "version": "0.1.0",
            "description": description,
            "license": "MIT OR Apache-2.0",
            "entry": { "wasm": "plugin.wasm" }
        });
        if !permissions.is_empty() {
            manifest["permissions"] = serde_json::json!(permissions);
        }
        Ok(serde_json::to_string_pretty(&manifest)? + "\n")
    };
    let code = |lib: &str, testing: &str, description: &str, permissions: &[&str]| -> Result<Vec<(&'static str, String)>> {
        Ok(vec![
            ("Cargo.toml", fill(&CARGO.replace("{{testing}}", testing))),
            ("src/lib.rs", fill(lib)),
            (MANIFEST_FILE, manifest(description, permissions)?),
            (".gitignore", "/target/\n/plugin.wasm\n/*.craftplugin\n/fixtures/*/actual.png\n/fixtures/*/diff.png\n".into()),
        ])
    };
    let files = match &template {
        Template::Effect => code(TINT, "", "Tints the layer.", &[])?,
        Template::Tested(made) => code(made.lib, TESTING, made.description, made.permissions)?,
        Template::Data => vec![(MANIFEST_FILE, fill(DATA_MANIFEST)), ("warm.cube", DATA_LUT.into())],
    };

    if !matches!(template, Template::Data) {
        kit::require_published(&flags, env!("CRAFT_EXT_REV"))?;
    }
    let dir = Path::new(name);
    fs::create_dir(dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    let write = || -> Result<()> {
        for (path, text) in files {
            let path = dir.join(path);
            fs::create_dir_all(path.parent().ok_or("invalid template path")?)?;
            fs::write(path, text)?;
        }
        if matches!(template, Template::Effect) {
            let example = dir.join("fixtures/tint-white");
            let config = serde_json::json!({"effect": name, "params": {"amount": 100.0, "tint": [1.0, 0.5, 0.25, 1.0]}});
            Picture { width: 1, height: 1, pixels: vec![[1.0; 4]] }.save(&example.join("input.png"))?;
            Picture { width: 1, height: 1, pixels: vec![[1.0, 0.5, 0.25, 1.0]] }.save(&example.join("expected.png"))?;
            fs::write(example.join("params.json"), serde_json::to_string_pretty(&config)? + "\n")?;
        }
        Ok(())
    };
    if let Err(error) = write() {
        let _ = fs::remove_dir_all(dir);
        return Err(format!("{}: {error}", dir.display()).into());
    }
    match template {
        Template::Effect => println!("Created {name}. Run craft-ext build {name}, then craft-ext check {name}."),
        Template::Tested(_) => {
            println!("Created {name}. Run cargo test in {name}, then craft-ext build {name} and craft-ext check {name}.");
        }
        Template::Data => {
            println!("Created {name}. Run craft-ext pack {name}.")
        }
    }
    Ok(())
}
