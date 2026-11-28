use serde::{Deserialize, Deserializer, Serialize};

/// Width of one pixel over its height; square pixels are 1.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
#[serde(transparent)]
pub struct PixelAspect(pub f64);

impl Default for PixelAspect {
    fn default() -> PixelAspect {
        PixelAspect(1.0)
    }
}

/// The colour space the app renders in. A space the kit does not know arrives as `None`.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum WorkingSpace {
    Srgb,
    SrgbLinear,
    Rec709,
    Rec2020,
    DisplayP3,
    Acescg,
    Aces2065,
}

/// Motion blur settings of the comp: shutter angle and phase in degrees, and the samples per frame.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct Shutter {
    pub angle: f64,
    pub phase: f64,
    pub samples: u32,
}

pub(crate) fn known_space<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<WorkingSpace>, D::Error> {
    let id = Option::<serde_json::Value>::deserialize(deserializer)?;
    Ok(id.and_then(|id| serde_json::from_value(id).ok()))
}
