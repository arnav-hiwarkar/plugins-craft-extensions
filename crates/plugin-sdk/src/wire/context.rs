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

const PQ_PEAK_NITS: f32 = 10_000.0;
const HLG_PEAK_NITS: f32 = 1_000.0;
const HDR_WHITE_NITS: f32 = 203.0;

impl WorkingSpace {
    /// A colour param's value, which is always sRGB-encoded Rec.709 with straight alpha, in this space.
    pub fn of_srgb(&self, rgba: [f32; 4]) -> [f32; 4] {
        if (self.primaries, self.transfer) == (Primaries::Rec709, Transfer::Srgb) {
            return rgba;
        }
        let linear = [rgba[0], rgba[1], rgba[2]].map(crate::math::srgb_to_linear);
        let to = match self.primaries {
            Primaries::Rec709 => [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
            Primaries::P3 => [[0.822_462, 0.177_538, 0.0], [0.033_194, 0.966_806, 0.0], [0.017_083, 0.072_397, 0.910_520]],
            Primaries::Rec2020 => [[0.627_404, 0.329_282, 0.043_314], [0.069_097, 0.919_540, 0.011_361], [0.016_392, 0.088_013, 0.895_595]],
            Primaries::AcesCg => [[0.613_132, 0.339_538, 0.047_330], [0.070_193, 0.916_354, 0.013_453], [0.020_616, 0.109_570, 0.869_815]],
        };
        let mixed = to.map(|row| row[0] * linear[0] + row[1] * linear[1] + row[2] * linear[2]);
        let white = self.hdr_white_nits.unwrap_or(HDR_WHITE_NITS);
        let encoded = mixed.map(|value| match self.transfer {
            Transfer::Linear => value,
            Transfer::Srgb => crate::math::linear_to_srgb(value),
            Transfer::Pq => pq(value * white / PQ_PEAK_NITS),
            Transfer::Hlg => hlg(value * white / HLG_PEAK_NITS),
        });
        [encoded[0], encoded[1], encoded[2], rgba[3]]
    }
}

fn pq(light: f32) -> f32 {
    let (m1, m2, c1, c2, c3) = (0.159_301_76, 78.843_75, 0.835_937_5, 18.851_563, 18.6875);
    let y = light.max(0.0).powf(m1);
    ((c1 + c2 * y) / (1.0 + c3 * y)).powf(m2)
}

fn hlg(light: f32) -> f32 {
    let (a, b, c) = (0.178_832_77, 0.284_668_92, 0.559_910_7);
    let light = light.max(0.0);
    if light <= 1.0 / 12.0 { (3.0 * light).sqrt() } else { a * (12.0 * light - b).ln() + c }
}

/// Motion blur settings of the comp: shutter angle and phase in degrees, and the samples per frame.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct Shutter {
    pub angle: f64,
    pub phase: f64,
    pub samples: u32,
}

#[cfg(test)]
mod tests {
    use super::{Primaries, Transfer, WorkingSpace};

    #[test]
    fn a_colour_param_reads_the_same_in_its_own_space_and_converts_into_another() {
        let orange = [1.0, 0.5, 0.0, 0.25];
        assert_eq!(WorkingSpace::from(false).of_srgb(orange), orange);
        let linear = WorkingSpace::from(true).of_srgb(orange);
        assert!((linear[1] - 0.214).abs() < 1e-3 && (linear[0] - 1.0).abs() < 1e-5 && linear[3] == 0.25, "{linear:?}");
        let wide = WorkingSpace { primaries: Primaries::Rec2020, transfer: Transfer::Linear, hdr_white_nits: None }.of_srgb([1.0, 0.0, 0.0, 1.0]);
        assert!(wide[0] < 1.0 && wide[1] > 0.0 && wide[2] > 0.0, "pure Rec.709 red sits inside Rec.2020: {wide:?}");
        let white = |nits| WorkingSpace { primaries: Primaries::Rec709, transfer: Transfer::Pq, hdr_white_nits: Some(nits) }.of_srgb([1.0; 4])[0];
        assert!(white(100.0) < white(203.0) && white(10_000.0) > 0.999, "1.0 is the HDR white in nits");
    }
}
