use serde::{Deserialize, Serialize};

/// Width of one pixel over its height; square pixels are 1.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
#[serde(transparent)]
pub struct PixelAspect(pub f64);

impl Default for PixelAspect {
    fn default() -> PixelAspect {
        PixelAspect(1.0)
    }
}

/// The colour space pixels are rendered in.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct WorkingSpace {
    pub primaries: Primaries,
    pub transfer: Transfer,
    /// With [`Transfer::Pq`] or [`Transfer::Hlg`], the brightness in nits that 1.0 stands for.
    #[serde(default)]
    pub hdr_white_nits: Option<f32>,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Primaries {
    Rec709,
    P3,
    Rec2020,
    AcesCg,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Transfer {
    Linear,
    Srgb,
    Pq,
    Hlg,
}

impl Default for WorkingSpace {
    fn default() -> Self {
        WorkingSpace::from(false)
    }
}

impl From<bool> for WorkingSpace {
    /// `true` is linear Rec.709 and `false` is sRGB-encoded Rec.709.
    fn from(linear: bool) -> Self {
        WorkingSpace { primaries: Primaries::Rec709, transfer: if linear { Transfer::Linear } else { Transfer::Srgb }, hdr_white_nits: None }
    }
}

/// Motion blur settings of the comp: shutter angle and phase in degrees, and the samples per frame.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct Shutter {
    pub angle: f64,
    pub phase: f64,
    pub samples: u32,
}
