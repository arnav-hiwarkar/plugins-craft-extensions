use std::fs;
use std::path::Path;

use craft_plugin::{API, MANIFEST_FILE};
use craft_plugin_host::testing::Picture;

use crate::Result;
use crate::pin::KIT_URL;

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

[workspace]
"#;

const LIB: &str = r#"use craft_plugin::prelude::*;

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

/// The start of every id `craft-ext new` writes; the author replaces it with their own.
pub(crate) const PLACEHOLDER_ID: &str = "com.example.";

pub(crate) fn run(name: &str) -> Result<()> {
    if name.len() > 40
        || !name.starts_with(|c: char| c.is_ascii_lowercase())
        || name.split('-').any(str::is_empty)
        || !name.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
    {
        return Err("use a name of up to 40 lowercase letters, digits and single hyphens, starting with a letter".into());
    }

    let dir = Path::new(name);
    let title = name.split('-').map(|word| word[..1].to_ascii_uppercase() + &word[1..]).collect::<Vec<_>>().join(" ");
    let manifest = serde_json::json!({
        "api": API,
        "id": format!("{PLACEHOLDER_ID}{name}"),
        "name": title,
        "version": "0.1.0",
        "description": "Tints the layer.",
        "license": "MIT OR Apache-2.0",
        "entry": { "wasm": "plugin.wasm" }
    });
    let cargo = CARGO.replace("{{name}}", name).replace("{{kit}}", KIT_URL).replace("{{rev}}", env!("CRAFT_EXT_REV"));
    let files = [
        ("Cargo.toml", cargo),
        ("src/lib.rs", LIB.replace("{{name}}", name).replace("{{title}}", &title)),
        (MANIFEST_FILE, serde_json::to_string_pretty(&manifest)? + "\n"),
        (".gitignore", "/target/\n/plugin.wasm\n/*.craftplugin\n/fixtures/*/actual.png\n/fixtures/*/diff.png\n".into()),
    ];

    fs::create_dir(dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    let write = || -> Result<()> {
        fs::create_dir(dir.join("src"))?;
        for (path, text) in files {
            fs::write(dir.join(path), text)?;
        }
        let example = dir.join("fixtures/tint-white");
        let config = serde_json::json!({"effect": name, "params": {"amount": 100.0, "tint": [1.0, 0.5, 0.25, 1.0]}});
        Picture { width: 1, height: 1, pixels: vec![[1.0; 4]] }.save(&example.join("input.png"))?;
        Picture { width: 1, height: 1, pixels: vec![[1.0, 0.5, 0.25, 1.0]] }.save(&example.join("expected.png"))?;
        fs::write(example.join("params.json"), serde_json::to_string_pretty(&config)? + "\n")?;
        Ok(())
    };
    if let Err(error) = write() {
        let _ = fs::remove_dir_all(dir);
        return Err(format!("{}: {error}", dir.display()).into());
    }
    println!("Created {name}. Run craft-ext build {name}, then craft-ext check {name}.");
    Ok(())
}
