use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use craft_plugin::{EffectSpec, ParamKind, RunMode, Value};
use craft_plugin_host::testing::{Pattern, Picture, Render, TestPlugin, difference};

use crate::args::Flags;
use crate::bundle::{self, Builds};
use crate::{Result, USAGE};

const STORED_FRAME_TOLERANCE: u8 = 1;
const BENCH_SIZES: [[u32; 2]; 2] = [[1920, 1080], [3840, 2160]];

pub(crate) fn run(args: &[OsString]) -> Result<()> {
    let valued = ["--effect", "--set", "--in", "--pattern", "--size", "--time", "--scale", "--out", "--rounds", "--compare"];
    let flags = Flags::parse(args, &valued, &["--native"])?;
    let size = flags.one("--size")?.map(size).transpose()?;
    let pattern = flags
        .one("--pattern")?
        .map(|name| Pattern::named(name).ok_or_else(|| format!("--pattern {name}: pick one of {}", Pattern::NAMES.join(", "))))
        .transpose()?;
    let (time, scale, rounds) = (flags.number("--time", 0.0)?, flags.number("--scale", 1.0)?, flags.number("--rounds", 1u32)?.max(1));
    let wanted = if flags.has("--native") { Builds::Native } else { Builds::Preferred };
    let mut loaded = bundle::load(&flags.directory, wanted)?;
    let (mode, plugin) = loaded.builds.pop().ok_or("no build to render with")?;
    let effects = &plugin.plugin().contributions().effects;
    let wanted = flags.one("--effect")?;
    let spec = match wanted {
        Some(id) => effects.iter().find(|spec| spec.id == id).ok_or_else(|| {
            let ids: Vec<&str> = effects.iter().map(|spec| spec.id.as_str()).collect();
            format!("--effect {id}: this plugin has {}", ids.join(", "))
        })?,
        None => effects.first().ok_or("this plugin has no effects to render")?,
    };
    let mut render = plugin.render(&spec.id).time(time).scale(scale);
    if let Some([width, height]) = size {
        render = render.size(width, height);
    }
    if let Some(pattern) = pattern {
        render = render.on(pattern);
    }
    if let Some(path) = flags.path("--in") {
        render = render.input(Picture::open(&path)?);
    }
    for pair in flags.all("--set")? {
        let (id, value) = set(spec, pair)?;
        render = render.set(&id, value);
    }
    let source = render.source();
    let (picture, took) = layers_from_source(spec, render, &source).timed(rounds)?;
    let out = flags.path("--out").unwrap_or_else(|| flags.directory.join("target").join(format!("{}.png", spec.id)));
    picture.save(&out)?;
    let best = if rounds > 1 { format!("best of {rounds}: ") } else { String::new() };
    let (width, height) = (picture.width, picture.height);
    println!("rendered `{}` at {width}x{height} in {best}{:.2} ms ({}): {}", spec.id, millis(took), kind(mode), out.display());
    if let Some(stored) = flags.path("--compare") {
        matches_stored_frame(&picture, &stored)?;
        println!("matches the stored frame {}", stored.display());
    }
    Ok(())
}

pub(crate) fn bench(args: &[OsString]) -> Result<()> {
    let flags = Flags::parse(args, &["--rounds", "--size"], &[])?;
    let rounds = flags.number("--rounds", 5u32)?.max(1);
    let mut sizes = flags.all("--size")?.into_iter().map(size).collect::<Result<Vec<_>>>()?;
    if sizes.is_empty() {
        sizes = BENCH_SIZES.to_vec();
    }
    let loaded = bundle::load(&flags.directory, Builds::Every)?;
    let Some((_, first)) = loaded.builds.first() else { return Err(USAGE.into()) };
    println!("load average before: {}; best of {rounds} renders on the photo pattern with default parameters", machine_load());
    let columns: String = loaded.builds.iter().map(|(mode, _)| format!(" {:>12}", kind(*mode))).collect();
    let ratio = if loaded.builds.len() > 1 { "    ratio" } else { "" };
    println!("{:<24} {:>10}{columns}{ratio}", "effect", "size");
    for spec in &first.plugin().contributions().effects {
        for &[width, height] in &sizes {
            let time = |plugin: &TestPlugin| {
                let render = plugin.render(&spec.id).size(width, height);
                let source = render.source();
                layers_from_source(spec, render, &source).timed(rounds).map(|(_, took)| took)
            };
            let times = loaded.builds.iter().map(|(_, plugin)| time(plugin)).collect::<std::result::Result<Vec<_>, _>>()?;
            let columns: String = times.iter().map(|took| format!(" {:>9.2} ms", millis(*took))).collect();
            let ratio = match times.as_slice() {
                [sandboxed, native] => format!(" {:>7.2}x", sandboxed.as_secs_f64() / native.as_secs_f64().max(1e-9)),
                _ => String::new(),
            };
            println!("{:<24} {:>10}{columns}{ratio}", spec.id, format!("{width}x{height}"));
        }
    }
    println!("load average after: {}", machine_load());
    Ok(())
}

/// Gives every layer parameter of `spec` the source picture.
pub(crate) fn layers_from_source<'a>(spec: &EffectSpec, render: Render<'a>, source: &Picture) -> Render<'a> {
    let layers = spec.params.iter().filter(|param| param.kind == ParamKind::Layer);
    layers.fold(render, |render, param| render.layer(&param.id, source.clone()))
}

fn value(id: &str, text: &str, kind: &ParamKind) -> Result<Value> {
    let numbers = |count: &[usize]| {
        let list = text.split(',').map(|part| part.trim().parse::<f64>()).collect::<std::result::Result<Vec<f64>, _>>().ok()?;
        count.contains(&list.len()).then_some(list)
    };
    let wrong = |accepts: &str| -> Box<dyn std::error::Error> { format!("--set {id}={text}: `{id}` takes {accepts}").into() };
    match kind {
        ParamKind::Slider { .. } | ParamKind::Percent { .. } | ParamKind::Angle { .. } => {
            text.trim().parse().map(Value::Number).map_err(|_| wrong("a number, such as 2.5"))
        }
        ParamKind::Int { .. } => text.trim().parse::<i64>().map(|n| Value::Number(n as f64)).map_err(|_| wrong("a whole number, such as 6")),
        ParamKind::Checkbox { .. } => match text {
            "true" | "on" => Ok(Value::Bool(true)),
            "false" | "off" => Ok(Value::Bool(false)),
            _ => Err(wrong("true, false, on or off")),
        },
        ParamKind::Choice { options, .. } => options
            .iter()
            .find(|option| option.id == text || option.label.eq_ignore_ascii_case(text))
            .map(|option| Value::Text(option.id.clone()))
            .ok_or_else(|| {
                wrong(&format!("one of the option ids {}", options.iter().map(|option| option.id.as_str()).collect::<Vec<_>>().join(", ")))
            }),
        ParamKind::Point { .. } => numbers(&[2]).map(Value::List).ok_or_else(|| wrong("a point as two numbers, such as 960,540")),
        ParamKind::Point3 { .. } => numbers(&[3]).map(Value::List).ok_or_else(|| wrong("a 3D point as three numbers, such as 960,540,0")),
        ParamKind::Color { .. } => numbers(&[3, 4])
            .map(|mut list| {
                list.resize(4, 1.0);
                Value::List(list)
            })
            .ok_or_else(|| wrong("a colour as three or four numbers from 0 to 1, such as 1,0.5,0,1")),
        ParamKind::Text { .. } | ParamKind::Custom { .. } | ParamKind::Curve { .. } => Ok(Value::Text(text.to_string())),
        ParamKind::Gradient { .. } => serde_json::from_str(text)
            .map(Value::Gradient)
            .map_err(|_| wrong(r#"a gradient as JSON, such as {"colors":[[0,[0,0,0,1]],[1,[1,1,1,1]]]}"#)),
        ParamKind::Layer | ParamKind::Mask => Err(wrong("no value: render fills it from the input picture")),
        ParamKind::File { .. } => craft_plugin_host::file_ref(std::path::Path::new(text))
            .map(Value::File)
            .map_err(|error| wrong(&format!("a file that can be read ({error})"))),
        ParamKind::Button => Err(wrong("no value: it is a button")),
    }
}

fn set(spec: &EffectSpec, pair: &str) -> Result<(String, Value)> {
    let (id, text) = pair.split_once('=').ok_or_else(|| format!("--set {pair}: write it as ID=VALUE, such as radius=20 or tint=1,0.5,0,1"))?;
    let param = spec.params.iter().find(|param| param.id == id).ok_or_else(|| {
        let ids: Vec<&str> = spec.params.iter().map(|param| param.id.as_str()).collect();
        format!("--set {pair}: effect `{}` has no parameter `{id}`; its parameters are {}", spec.id, ids.join(", "))
    })?;
    Ok((id.to_string(), value(id, text, &param.kind)?))
}

fn size(text: &str) -> Result<[u32; 2]> {
    let (width, height) = text.split_once('x').ok_or_else(|| format!("--size {text}: write it as WIDTHxHEIGHT, such as 1920x1080"))?;
    let side = |side: &str| side.parse::<u32>().ok().filter(|side| (1..=16384).contains(side));
    match (side(width), side(height)) {
        (Some(width), Some(height)) => Ok([width, height]),
        _ => Err(format!("--size {text}: each side must be 1 to 16384").into()),
    }
}

fn matches_stored_frame(picture: &Picture, stored: &Path) -> Result<()> {
    let expected = Picture::open(&PathBuf::from(stored))?;
    if [expected.width, expected.height] != [picture.width, picture.height] {
        let (path, width, height) = (stored.display(), expected.width, expected.height);
        return Err(format!("{path} is {width}x{height} but the render is {}x{}", picture.width, picture.height).into());
    }
    let found = difference(&expected.rgba8(), &picture.rgba8(), picture.width, STORED_FRAME_TOLERANCE);
    let Some((x, y)) = found.first else { return Ok(()) };
    Err(format!(
        "{}: {} of {} pixels are off by more than {STORED_FRAME_TOLERANCE}/255 (largest {}/255, first at ({x}, {y}))",
        stored.display(),
        found.differing,
        picture.pixels.len(),
        found.largest
    )
    .into())
}

fn kind(mode: RunMode) -> &'static str {
    match mode {
        RunMode::Sandboxed => "sandboxed",
        RunMode::Unsandboxed => "native",
    }
}

fn millis(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1000.0
}

fn machine_load() -> String {
    Command::new("uptime")
        .output()
        .ok()
        .and_then(|out| String::from_utf8(out.stdout).ok())
        .and_then(|text| text.split("load average").nth(1).map(|rest| rest.trim_start_matches(['s', ':', ' ']).trim().to_string()))
        .unwrap_or_else(|| "not measured".into())
}

#[cfg(test)]
mod tests {
    use craft_plugin::{EffectSpec, Param, Value};

    use super::{set, size};

    #[test]
    fn a_set_value_is_read_as_the_kind_its_parameter_declares_and_a_wrong_value_names_the_parameter_and_what_it_takes() {
        let spec = EffectSpec::new("card", "Card", "Text").params(vec![
            Param::text("title", "Title", "Hello"),
            Param::checkbox("glow", "Glow", false),
            Param::slider("radius", "Radius", 1.0, 0.0..=10.0),
            Param::color("tint", "Tint", [1.0; 4]),
            Param::choice("mode", "Mode", &[("add", "Add"), ("screen", "Screen")], "add"),
        ]);
        let read = |pair: &str| set(&spec, pair).map(|(_, value)| value).map_err(|error| error.to_string());
        assert_eq!(read("title=Hello, world"), Ok(Value::Text("Hello, world".into())));
        assert_eq!(read("glow=on"), Ok(Value::Bool(true)));
        assert_eq!(read("radius=2.5"), Ok(Value::Number(2.5)));
        assert_eq!(read("tint=1,0.5,0"), Ok(Value::List(vec![1.0, 0.5, 0.0, 1.0])));
        assert_eq!(read("mode=screen"), Ok(Value::Text("screen".into())));
        assert_eq!(read("mode=Add"), Ok(Value::Text("add".into())));
        assert_eq!(read("radius=on"), Err("--set radius=on: `radius` takes a number, such as 2.5".into()));
        assert_eq!(read("mode=2"), Err("--set mode=2: `mode` takes one of the option ids add, screen".into()));
        assert_eq!(
            read("radus=2"),
            Err("--set radus=2: effect `card` has no parameter `radus`; its parameters are title, glow, radius, tint, mode".into())
        );
        assert_eq!(size("1920x1080").ok(), Some([1920, 1080]));
        assert!(size("1920").is_err() && size("0x4").is_err());
    }
}
