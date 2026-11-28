use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use craft_plugin::{EffectSpec, ParamKind};
use craft_plugin_host::testing::{Picture, Render, difference};
use serde::Deserialize;

use crate::{Result, file_in};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Fixture {
    pub effect: String,
    #[serde(default = "empty_params")]
    pub params: serde_json::Value,
    #[serde(default)]
    pub tolerance: u8,
    pub size: Option<[u32; 2]>,
    #[serde(default)]
    time: f64,
    #[serde(default = "full_scale")]
    scale: f64,
    #[serde(default)]
    float: bool,
    #[serde(default)]
    masks: Vec<Mask>,
    /// Layer parameter to picture file in the fixture folder; the others get the input picture.
    #[serde(default)]
    layers: BTreeMap<String, String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Mask {
    points: Vec<[f64; 2]>,
    #[serde(default = "closed")]
    closed: bool,
}

fn full_scale() -> f64 {
    1.0
}

fn closed() -> bool {
    true
}

fn empty_params() -> serde_json::Value {
    serde_json::json!({})
}

impl Fixture {
    /// Everything but the pictures: parameters, time, scale, depth and masks.
    pub fn apply<'a>(&self, render: Render<'a>) -> Render<'a> {
        let render = render.with(self.params.clone()).time(self.time).scale(self.scale);
        let render = if self.float { render.float() } else { render };
        self.masks.iter().fold(render, |render, mask| render.mask(&mask.points, mask.closed))
    }

    pub fn layers(&self, dir: &Path, effect: &EffectSpec) -> Result<Vec<(String, Picture)>> {
        let open = |(id, file): (&String, &String)| {
            if !effect.params.iter().any(|param| param.id == *id && param.kind == ParamKind::Layer) {
                return Err(format!("effect `{}` has no layer parameter `{id}`", effect.id).into());
            }
            Ok((id.clone(), Picture::open(&file_in(dir, file)?)?))
        };
        self.layers.iter().map(open).collect()
    }

    pub fn source(&self, dir: &Path) -> Result<Picture> {
        if let Some([width, height]) = self.size {
            if width == 0 || height == 0 || u64::from(width) * u64::from(height) > 16_777_216 {
                return Err("size must have positive dimensions and at most 16777216 pixels".into());
            }
            if dir.join("input.png").symlink_metadata().is_ok() {
                return Err("choose either size or input.png".into());
            }
            Ok(Picture::new(width, height))
        } else {
            Ok(Picture::open(&file_in(dir, "input.png")?)?)
        }
    }
}

pub(crate) fn compare(dir: &Path, actual: &Picture, tolerance: u8, bless: bool) -> Result<()> {
    let expected_path = dir.join("expected.png");
    match expected_path.symlink_metadata() {
        Ok(metadata) if metadata.is_symlink() => {
            return Err(format!("{} is a symlink; expected.png must be a plain file", expected_path.display()).into());
        }
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            return Err(format!("{}: {error}", expected_path.display()).into());
        }
        _ => {}
    }
    let actual_path = dir.join("actual.png");
    let diff_path = dir.join("diff.png");
    if bless {
        save(actual, &expected_path)?;
    } else {
        let expected = file_in(dir, "expected.png").and_then(|path| Ok(Picture::open(&path)?));
        let mismatch = match expected {
            Ok(expected) if (expected.width, expected.height) == (actual.width, actual.height) => {
                let found = difference(&expected.rgba8(), &actual.rgba8(), actual.width, tolerance);
                found.first.map(|(x, y)| {
                    let pixels = found.image.as_chunks::<4>().0.iter().map(|pixel| pixel.map(|channel| f32::from(channel) / 255.0)).collect();
                    (
                        Picture { width: actual.width, height: actual.height, pixels },
                        format!(
                            "{} pixels differ by more than {tolerance}/255 (largest {}/255, first at ({x}, {y}))",
                            found.differing, found.largest
                        ),
                    )
                })
            }
            other => {
                let message = match other {
                    Ok(expected) => format!("expected {}x{}, rendered {}x{}", expected.width, expected.height, actual.width, actual.height),
                    Err(error) => error.to_string(),
                };
                let pixels = vec![[1.0, 0.0, 0.0, 1.0]; actual.pixels.len()];
                Some((Picture { width: actual.width, height: actual.height, pixels }, message))
            }
        };
        if let Some((diff, message)) = mismatch {
            save(actual, &actual_path)?;
            save(&diff, &diff_path)?;
            return Err(format!("{message}. See {} and {}", actual_path.display(), diff_path.display()).into());
        }
    }
    for path in [actual_path, diff_path] {
        if let Err(error) = fs::remove_file(&path)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            return Err(format!("{}: {error}", path.display()).into());
        }
    }
    Ok(())
}

fn save(picture: &Picture, path: &Path) -> Result<()> {
    let directory = path.parent().ok_or("missing output directory")?;
    let file = tempfile::Builder::new().suffix(".png").tempfile_in(directory)?;
    picture.save(file.path())?;
    file.persist(path)?;
    Ok(())
}
