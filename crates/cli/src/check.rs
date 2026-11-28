use std::collections::BTreeSet;
use std::fmt::Display;
use std::fs;
use std::path::{Path, PathBuf};

use craft_plugin::{MANIFEST_FILE, Manifest, RunMode};
use craft_plugin_host::Bundle;
use craft_plugin_host::testing::{Picture, Render, TestPlugin};

use crate::{Result, bundle, file_in, fixture, new, render};

pub(crate) fn run(directory: &Path, bless: bool) -> Result<()> {
    let unknown = Context { plugin: &directory.display().to_string(), contribution: "bundle" };
    let dir = directory.canonicalize().map_err(|error| unknown.error("manifest", error))?;
    let path = dir.join(MANIFEST_FILE);
    let text = fs::read_to_string(&path).map_err(|error| unknown.error("manifest", format_args!("{}: {error}", path.display())))?;
    let raw: serde_json::Value =
        serde_json::from_str(&text).map_err(|error| unknown.error("manifest", format_args!("{}: {error}", path.display())))?;
    let context = Context { plugin: raw["id"].as_str().unwrap_or(unknown.plugin), contribution: "bundle" };
    let manifest = Manifest::parse(&text).map_err(|error| context.error("manifest", format_args!("{}: {error}", path.display())))?;
    if !manifest.has_wasm() {
        return Err(context.error("manifest", "check needs a WASM entry in plugin.json"));
    }
    let staged = tempfile::tempdir().map_err(|error| context.error("load", error))?;
    bundle::copy(&dir, staged.path(), &manifest, &text).map_err(|error| context.error("load", error))?;
    let bundle = Bundle::open(staged.path()).map_err(|error| context.error("load", error))?.with_mode(RunMode::Sandboxed);
    let plugin = TestPlugin::load(&bundle).map_err(|error| match error.strip_prefix("the plugin could not be loaded: ") {
        Some(detail) if described_contribution(detail).is_none() => context.error("load", error),
        Some(detail) => context.describe(detail, &error),
        None => context.describe(&error, &error),
    })?;
    require_simd(&dir, &manifest).map_err(|error| context.error("load", error))?;
    let contributions = plugin.plugin().contributions();
    craft_plugin_host::validate(&bundle.manifest, contributions).map_err(|error| context.describe(&error, &error))?;

    let fixtures = fixture_dirs(&dir).map_err(|error| context.error("fixture compare", error))?;
    if bless && fixtures.is_empty() {
        return Err(context.error("fixture compare", "no fixtures to bless"));
    }
    let mut tested = BTreeSet::new();
    for folder in &fixtures {
        let name = folder.file_name().unwrap_or_default().to_string_lossy();
        let contribution = format!("fixture `{name}`");
        let fixture_context = Context { contribution: &contribution, ..context };
        let config =
            file_in(folder, "params.json").and_then(|path| Ok(fs::read(path)?)).map_err(|error| fixture_context.error("fixture compare", error))?;
        let config: fixture::Fixture = serde_json::from_slice(&config).map_err(|error| fixture_context.error("fixture compare", error))?;
        let contribution = format!("effect `{}` fixture `{name}`", config.effect);
        let effect_context = Context { contribution: &contribution, ..context };
        let effect = contributions
            .effects
            .iter()
            .find(|effect| effect.id == config.effect)
            .ok_or_else(|| effect_context.error("describe", "unknown effect"))?;
        let source = config.source(folder).map_err(|error| effect_context.error("fixture compare", error))?;
        let layers = config.layers(folder, effect).map_err(|error| effect_context.error("fixture compare", error))?;
        let render = config.apply(plugin.render(&effect.id)).input(source.clone());
        let render = render::layers_from_source(effect, render, &source);
        let render = layers.into_iter().fold(render, |render, (id, picture)| render.layer(&id, picture));
        let actual = render_effect(effect_context, render)?;
        fixture::compare(folder, &actual, config.tolerance, bless).map_err(|error| effect_context.error("fixture compare", error))?;
        tested.insert(&effect.id);
    }
    for effect in contributions.effects.iter().filter(|effect| !tested.contains(&effect.id)) {
        let contribution = format!("effect `{}`", effect.id);
        let render = plugin.render(&effect.id);
        let source = render.source();
        render_effect(Context { contribution: &contribution, ..context }, render::layers_from_source(effect, render, &source))?;
    }
    match (fixtures.len(), bless) {
        (0, _) => println!("no fixtures: smoke render only"),
        (1, false) => println!("1 fixture passed"),
        (count, false) => println!("{count} fixtures passed"),
        (1, true) => println!("1 fixture blessed"),
        (count, true) => println!("{count} fixtures blessed"),
    }
    println!("Checked {} and rendered {} effect(s).", manifest.id, contributions.effects.len());
    if manifest.id.starts_with(new::PLACEHOLDER_ID) {
        eprintln!("warning: plugin id `{}` is the placeholder `craft-ext new` writes; give it your own before publishing", manifest.id);
    }
    Ok(())
}

#[derive(Clone, Copy)]
struct Context<'a> {
    plugin: &'a str,
    contribution: &'a str,
}

impl Context<'_> {
    fn describe(self, detail: &str, error: &str) -> Box<dyn std::error::Error> {
        match described_contribution(detail) {
            Some(contribution) => Context { contribution, ..self }.error("describe", error),
            None => self.error("describe", error),
        }
    }

    fn error(self, phase: &str, error: impl Display) -> Box<dyn std::error::Error> {
        format!("plugin `{}`, {}, {phase}: {error}", self.plugin, self.contribution).lines().map(str::trim).collect::<Vec<_>>().join(" ").into()
    }
}

fn described_contribution(error: &str) -> Option<&str> {
    let (kind, rest) = error.split_once(" `")?;
    if !matches!(kind, "effect" | "effect id" | "panel" | "command" | "task" | "tool") {
        return None;
    }
    let (id, _) = rest.split_once('`')?;
    error.get(..kind.len() + id.len() + 3)
}

fn render_effect(context: Context<'_>, render: Render<'_>) -> Result<Picture> {
    render.layout().map_err(|error| context.error("layout", error))?;
    render.run().map_err(|error| context.error("render", error))
}

fn fixture_dirs(dir: &Path) -> Result<Vec<PathBuf>> {
    let root = dir.join("fixtures");
    match root.symlink_metadata() {
        Ok(metadata) if metadata.is_dir() => {}
        Ok(_) => return Err(format!("{} must be a directory", root.display()).into()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.into()),
    }
    let mut fixtures = Vec::new();
    for entry in root.read_dir()? {
        let entry = entry?;
        let kind = entry.file_type()?;
        if kind.is_symlink() {
            return Err(format!("{} is a symlink; fixture entries must not be symlinks", entry.path().display()).into());
        }
        if kind.is_dir() {
            fixtures.push(entry.path());
        }
    }
    fixtures.sort();
    Ok(fixtures)
}

fn require_simd(dir: &Path, manifest: &Manifest) -> Result<()> {
    let name = manifest.entry.wasm.as_deref().ok_or("check needs a WASM entry in plugin.json")?;
    simd_module(name, &fs::read(file_in(dir, name)?)?)
}

fn simd_module(name: &str, module: &[u8]) -> Result<()> {
    if wasm_features(module).is_some_and(|features| features.contains("simd128")) {
        return Ok(());
    }
    Err(format!(
        "`{name}` was built without simd128; build it with craft-ext build, which passes -C target-feature=+simd128,+bulk-memory,+nontrapping-fptoint"
    )
    .into())
}

fn wasm_features(module: &[u8]) -> Option<BTreeSet<String>> {
    let leb = |at: &mut usize| -> Option<usize> {
        let (mut value, mut shift) = (0usize, 0u32);
        loop {
            let byte = *module.get(*at)?;
            *at += 1;
            value |= usize::from(byte & 0x7f).checked_shl(shift)?;
            shift += 7;
            if byte & 0x80 == 0 {
                return Some(value);
            }
        }
    };
    let bytes = |at: &mut usize, len: usize| -> Option<&[u8]> {
        let slice = module.get(*at..at.checked_add(len)?)?;
        *at += len;
        Some(slice)
    };
    let mut at = 8;
    while at < module.len() {
        let id = module[at];
        at += 1;
        let size = leb(&mut at)?;
        let end = at.checked_add(size)?;
        if id == 0 {
            let mut inner = at;
            let len = leb(&mut inner)?;
            if bytes(&mut inner, len)? == b"target_features" {
                let mut features = BTreeSet::new();
                for _ in 0..leb(&mut inner)? {
                    let prefix = *bytes(&mut inner, 1)?.first()?;
                    let len = leb(&mut inner)?;
                    let name = std::str::from_utf8(bytes(&mut inner, len)?).ok()?;
                    if prefix == b'+' {
                        features.insert(name.to_string());
                    }
                }
                return Some(features);
            }
        }
        at = end;
    }
    Some(BTreeSet::new())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::{simd_module, wasm_features};

    fn module(features: &[u8]) -> Vec<u8> {
        let mut section = vec![15];
        section.extend_from_slice(b"target_features");
        section.extend_from_slice(features);
        let mut module = b"\0asm\x01\0\0\0".to_vec();
        module.push(0);
        module.push(u8::try_from(section.len()).unwrap());
        module.extend_from_slice(&section);
        module
    }

    #[test]
    fn check_refuses_a_module_without_simd128() {
        let with = module(b"\x02+\x07simd128-\x0bbulk-memory");
        assert_eq!(wasm_features(&with), Some(BTreeSet::from(["simd128".to_string()])));
        assert!(simd_module("plugin.wasm", &with).is_ok());

        let disabled = module(b"\x01-\x07simd128");
        let plain = b"\0asm\x01\0\0\0".to_vec();
        let truncated = module(b"\x01+\x09simd");
        assert_eq!(wasm_features(&plain), Some(BTreeSet::new()));
        assert_eq!(wasm_features(&truncated), None);
        for refused in [disabled, plain, truncated] {
            let error = simd_module("plugin.wasm", &refused).unwrap_err().to_string();
            assert!(error.starts_with("`plugin.wasm` was built without simd128; build it with craft-ext build"), "{error}");
        }
    }
}
