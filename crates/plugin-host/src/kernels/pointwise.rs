use std::sync::OnceLock;

use craft_plugin::math::{linear_to_srgb, srgb_to_linear};
use craft_plugin::{BlendMode, Encoding, HostKernel, Measure, Negatives, Pixel};

use super::map::{self, Regs};

const LUMA: [f32; 3] = [0.2126, 0.7152, 0.0722];
const SEGMENT_SHIFT: u32 = 15;
const FIRST_SEGMENT: u32 = (1.0f32 / 16384.0).to_bits() >> SEGMENT_SHIFT;
const SEGMENTS: u32 = (16.0f32.to_bits() >> SEGMENT_SHIFT) - FIRST_SEGMENT;
const DITHER_LEVELS: f32 = 255.0;
const OCTAVE_SEED: u32 = 0x9e37_79b9;
const NOISE_SCALE: f32 = 1.0 / 65536.0 / DITHER_LEVELS;

pub(crate) fn row(kernel: &HostKernel, src: &[Pixel], top: &[Pixel], y: usize, regs: &mut Regs, out: &mut [Pixel]) {
    let pairs = out.iter_mut().zip(src);
    match kernel {
        HostKernel::Blend { mode, amount } => blend_row(*mode, *amount, src, top, out),
        HostKernel::Curves { table } => pairs.for_each(|(o, p)| *o = curves(table, *p)),
        HostKernel::Matrix { rows } => pairs.for_each(|(o, p)| *o = rows.map(|row| row[0] * p[0] + row[1] * p[1] + row[2] * p[2] + row[3] * p[3])),
        HostKernel::ToLinear => transfers().decode.row(src, out, Negatives::Mirror),
        HostKernel::ToSrgb => transfers().encode.row(src, out, Negatives::Mirror),
        HostKernel::Transfer { to: Encoding::Linear, negatives } => transfers().decode.row(src, out, *negatives),
        HostKernel::Transfer { to: Encoding::Srgb, negatives } => transfers().encode.row(src, out, *negatives),
        HostKernel::BrightnessCurve { measure, curve, range } => {
            let per_unit = (curve.len() - 1) as f32 / range;
            pairs.for_each(|(o, p)| *o = brightness_curve(*measure, curve, *range, per_unit, *p));
        }
        HostKernel::Dither { seed, origin } => {
            let row_y = (y as i64).wrapping_sub(origin[1]) as u32;
            pairs.enumerate().for_each(|(x, (o, p))| *o = dither(*p, (x as i64).wrapping_sub(origin[0]) as u32, row_y, *seed));
        }
        HostKernel::Noise { scale, octaves, seed, origin } => {
            let row_y = (y as i64).wrapping_sub(origin[1]) as u32 as i32 as f32;
            out.iter_mut().enumerate().for_each(|(x, o)| {
                let n = noise((x as i64).wrapping_sub(origin[0]) as u32 as i32 as f32, row_y, 1.0 / scale, *octaves, *seed);
                *o = [n, n, n, 1.0];
            });
        }
        HostKernel::HslRange { hue, saturation, lightness, softness } => pairs.for_each(|(o, p)| {
            let m = hsl_range(*p, *hue, *saturation, *lightness, *softness);
            *o = [m, m, m, 1.0];
        }),
        HostKernel::Map(m) => map::row(m, src, top, y, None, regs, out),
        HostKernel::LightAlpha => pairs.for_each(|(o, p)| *o = [p[0], p[1], p[2], p[3].max(p[0].max(p[1]).max(p[2]).clamp(0.0, 1.0))]),
        HostKernel::Blur { .. }
        | HostKernel::Resample { .. }
        | HostKernel::Convolve { .. }
        | HostKernel::Warp { .. }
        | HostKernel::Dilate { .. }
        | HostKernel::Erode { .. }
        | HostKernel::DirectionalBlur { .. }
        | HostKernel::Bilateral { .. }
        | HostKernel::Splat { .. }
        | HostKernel::Flow { .. } => {}
    }
}

fn soft_band(inside: f32, softness: f32) -> f32 {
    (inside / softness.max(f32::EPSILON) + 1.0).clamp(0.0, 1.0)
}

fn hsl_range(p: Pixel, hue: [f32; 2], saturation: [f32; 2], lightness: [f32; 2], softness: f32) -> f32 {
    if p[3] <= 0.0 {
        return 0.0;
    }
    let [r, g, b] = [p[0] / p[3], p[1] / p[3], p[2] / p[3]];
    let (max, min) = (r.max(g).max(b), r.min(g).min(b));
    let (l, d) = ((max + min) * 0.5, max - min);
    let (h, s) = if d <= f32::EPSILON {
        (0.0, 0.0)
    } else {
        let sector = if max == r {
            (g - b) / d + 6.0
        } else if max == g {
            (b - r) / d + 2.0
        } else {
            (r - g) / d + 4.0
        };
        (60.0 * (sector - 6.0 * (sector / 6.0).floor()), (d / (1.0 - (2.0 * l - 1.0).abs()).max(f32::EPSILON)).clamp(0.0, 1.0))
    };
    let wrap = |v: f32| v - 360.0 * (v / 360.0).floor();
    let width = if hue[1] - hue[0] >= 360.0 { 360.0 } else { wrap(hue[1] - hue[0]) };
    let offset = wrap(h - hue[0]);
    let hue_outside = if offset <= width { 0.0 } else { (offset - width).min(360.0 - offset) };
    let band = |v: f32, range: [f32; 2]| soft_band((v - range[0]).min(range[1] - v), softness);
    soft_band(-hue_outside, softness * 360.0) * band(s, saturation) * band(l, lightness) * p[3]
}

pub(crate) fn blend_channel(mode: BlendMode, b: f32, t: f32) -> f32 {
    match mode {
        BlendMode::Over | BlendMode::Add => b + t,
        BlendMode::Subtract => b - t,
        BlendMode::Multiply => b * t,
        BlendMode::Screen => b + t - b * t,
        BlendMode::Overlay if b <= 0.5 => 2.0 * b * t,
        BlendMode::Overlay => 1.0 - 2.0 * (1.0 - b) * (1.0 - t),
        BlendMode::Darken => b.min(t),
        BlendMode::Lighten => b.max(t),
        BlendMode::Difference => (b - t).abs(),
        BlendMode::ScreenHdr => b + t * (1.0 - b.clamp(0.0, 1.0)),
    }
}

fn blend_row(mode: BlendMode, amount: f32, src: &[Pixel], top: &[Pixel], out: &mut [Pixel]) {
    let pixels = out.iter_mut().zip(src).zip(top);
    macro_rules! each {
        ($($mode:ident),*) => {
            match mode {
                $(BlendMode::$mode if amount == 0.0 => pixels.for_each(|((o, b), _)| *o = *b),
                BlendMode::$mode if amount == 1.0 => pixels.for_each(|((o, b), t)| *o = blended(BlendMode::$mode, *b, *t)),
                BlendMode::$mode => pixels.for_each(|((o, b), t)| {
                    let blended = blended(BlendMode::$mode, *b, *t);
                    let mix = |c: usize| b[c] + amount * (blended[c] - b[c]);
                    *o = [mix(0), mix(1), mix(2), mix(3)];
                }),)*
            }
        };
    }
    each!(Over, Add, Subtract, Multiply, Screen, Overlay, Darken, Lighten, Difference, ScreenHdr);
}

#[inline(always)]
fn blended(mode: BlendMode, base: Pixel, top: Pixel) -> Pixel {
    let keep = 1.0 - top[3];
    let channel = |c: usize| if mode == BlendMode::Over { top[c] + base[c] * keep } else { blend_channel(mode, base[c], top[c]) };
    [channel(0), channel(1), channel(2), channel(3)]
}

pub(super) fn curve(table: &[Pixel], channel: usize, x: f32) -> f32 {
    let last = table.len() - 1;
    let t = x.clamp(0.0, 1.0) * last as f32;
    let i = (t as usize).min(last - 1);
    let (a, b) = (table[i][channel], table[i + 1][channel]);
    a + (b - a) * (t - i as f32)
}

fn curves(table: &[Pixel], p: Pixel) -> Pixel {
    let alpha = curve(table, 3, p[3]);
    let straight = |c: usize| if p[3] > 0.0 { p[c] / p[3] } else { 0.0 };
    let colour = |c: usize| curve(table, c, straight(c)) * alpha;
    [colour(0), colour(1), colour(2), alpha]
}

pub(crate) fn measure(measure: Measure, p: Pixel) -> f32 {
    match measure {
        Measure::MaxChannel => p[0].max(p[1]).max(p[2]),
        Measure::Luma => LUMA[0] * p[0] + LUMA[1] * p[1] + LUMA[2] * p[2],
    }
}

fn lookup(curve: &[f32], range: f32, per_unit: f32, m: f32) -> f32 {
    let last = curve.len() - 1;
    let t = if per_unit.is_finite() { m * per_unit } else { m / range * last as f32 };
    if m > range {
        let (a, b) = (curve[last - 1], curve[last]);
        return if a == b { b } else { b + (b - a) * (t - last as f32) };
    }
    let i = (t as usize).min(last - 1);
    let (a, b) = (curve[i], curve[i + 1]);
    a + (b - a) * (t - i as f32)
}

fn brightness_curve(kind: Measure, curve: &[f32], range: f32, per_unit: f32, p: Pixel) -> Pixel {
    let m = measure(kind, p);
    if m <= 0.0 {
        return [0.0, 0.0, 0.0, p[3]];
    }
    let gain = lookup(curve, range, per_unit, m) / m;
    [p[0] * gain, p[1] * gain, p[2] * gain, p[3]]
}

pub(crate) fn hash(x: u32, y: u32, seed: u32) -> u32 {
    let mut h = x.wrapping_mul(0x8da6_b343) ^ y.wrapping_mul(0xd816_3841) ^ seed.wrapping_mul(0xcb1a_b31f);
    h ^= h >> 16;
    h = h.wrapping_mul(0x7feb_352d);
    h ^= h >> 15;
    h = h.wrapping_mul(0x846c_a68b);
    h ^ (h >> 16)
}

fn lattice(x: u32, y: u32, seed: u32) -> f32 {
    (hash(x, y, seed) & 0xff_ffff) as f32 / 16_777_215.0
}

fn value_noise(x: f32, y: f32, seed: u32) -> f32 {
    let (x0, y0) = (x.floor(), y.floor());
    let smooth = |t: f32| t * t * (3.0 - 2.0 * t);
    let (fx, fy) = (smooth(x - x0), smooth(y - y0));
    let (ix, iy) = (x0 as i32 as u32, y0 as i32 as u32);
    let corner = |dx: u32, dy: u32| lattice(ix.wrapping_add(dx), iy.wrapping_add(dy), seed);
    let top = corner(0, 0) + (corner(1, 0) - corner(0, 0)) * fx;
    let bottom = corner(0, 1) + (corner(1, 1) - corner(0, 1)) * fx;
    top + (bottom - top) * fy
}

pub(crate) fn noise(x: f32, y: f32, frequency: f32, octaves: u32, seed: u32) -> f32 {
    let (mut sum, mut total, mut amplitude, mut frequency) = (0.0, 0.0, 1.0, frequency);
    for octave in 0..octaves {
        sum += amplitude * value_noise(x * frequency, y * frequency, seed.wrapping_add(octave.wrapping_mul(OCTAVE_SEED)));
        total += amplitude;
        amplitude *= 0.5;
        frequency *= 2.0;
    }
    sum / total
}

fn room(v: f32) -> f32 {
    (v * DITHER_LEVELS).clamp(0.0, 1.0) * ((1.0 - v) * DITHER_LEVELS).clamp(0.0, 1.0)
}

fn dither(p: Pixel, x: u32, y: u32, seed: u32) -> Pixel {
    let room = [room(p[0]), room(p[1]), room(p[2])];
    let h = hash(x, y, seed);
    let n = ((h & 0xffff) as f32 - (h >> 16) as f32) * NOISE_SCALE;
    [p[0] + n * room[0], p[1] + n * room[1], p[2] + n * room[2], p[3]]
}

struct Transfer {
    exact: fn(f32) -> f32,
    slope_at_zero: f32,
    segments: Vec<[f32; 2]>,
}

impl Transfer {
    fn new(exact: fn(f32) -> f32, slope_at_zero: f32) -> Transfer {
        let start = |i: u32| f32::from_bits((FIRST_SEGMENT + i) << SEGMENT_SHIFT);
        let segments = (0..SEGMENTS).map(|i| [exact(start(i)), (exact(start(i + 1)) - exact(start(i))) / (start(i + 1) - start(i))]).collect();
        Transfer { exact, slope_at_zero, segments }
    }

    fn row(&self, src: &[Pixel], out: &mut [Pixel], negatives: Negatives) {
        let (segments, exact, slope) = (&self.segments[..], self.exact, self.slope_at_zero);
        let linear_below_zero = negatives == Negatives::Linear;
        let first = f32::from_bits(FIRST_SEGMENT << SEGMENT_SHIFT);
        let eval = |x: f32| {
            if x < first {
                return if x >= 0.0 || linear_below_zero { x * slope } else { exact(x) };
            }
            let i = (x.to_bits() >> SEGMENT_SHIFT) - FIRST_SEGMENT;
            match segments.get(i as usize) {
                Some([value, slope]) => value + slope * (x - f32::from_bits((FIRST_SEGMENT + i) << SEGMENT_SHIFT)),
                None => exact(x),
            }
        };
        out.iter_mut().zip(src).for_each(|(o, p)| *o = [eval(p[0]), eval(p[1]), eval(p[2]), p[3]]);
    }
}

struct Transfers {
    decode: Transfer,
    encode: Transfer,
}

fn transfers() -> &'static Transfers {
    static TRANSFERS: OnceLock<Transfers> = OnceLock::new();
    TRANSFERS.get_or_init(|| Transfers { decode: Transfer::new(srgb_to_linear, 1.0 / 12.92), encode: Transfer::new(linear_to_srgb, 12.92) })
}
