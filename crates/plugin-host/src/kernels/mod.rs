mod flow;
mod fuse;
mod gpu;
mod map;
mod pointwise;
mod program;
#[cfg(test)]
mod tests;

use craft_plugin::{BlurShape, DAB_TILE, Dab, Filter, HostKernel, Pixel, Taps};

use rayon::prelude::*;

pub use fuse::{Fused, Op, Ref, Step, steps};
pub(crate) use fuse::{live_after, run as run_fused};
pub use gpu::{GpuStep, Lowered, StepImage, lower};
pub use program::{GpuBytes, GpuDraw, GpuPass, GpuPicture, GpuProgram, GpuSlot};

const CLEAR: Pixel = [0.0; 4];
const MIN_TASK_PIXELS: usize = 16 * 1024;

#[derive(Clone, Copy)]
pub(crate) struct Image<'a> {
    pub size: [u32; 2],
    pub pixels: &'a [Pixel],
}

impl Image<'_> {
    fn width(&self) -> usize {
        self.size[0] as usize
    }

    fn row(&self, y: usize) -> &[Pixel] {
        let width = self.width();
        &self.pixels[y * width..(y + 1) * width]
    }

    fn at(&self, x: isize, y: isize) -> Pixel {
        let [w, h] = self.size.map(|side| side as isize);
        if x < 0 || y < 0 || x >= w || y >= h { CLEAR } else { self.pixels[y as usize * w as usize + x as usize] }
    }
}

pub(crate) fn blur_taps(shape: BlurShape, radius: f32) -> Vec<f32> {
    let reach = radius.ceil().max(0.0) as isize;
    if reach == 0 {
        return vec![1.0];
    }
    let weight = |i: isize| match shape {
        BlurShape::Gaussian if i == 0 => 1.0,
        BlurShape::Gaussian => {
            let sigma = radius / 3.0;
            (-((i * i) as f32) / (2.0 * sigma * sigma)).exp()
        }
        BlurShape::Box => (radius + 1.0 - i.unsigned_abs() as f32).clamp(0.0, 1.0),
    };
    let raw: Vec<f32> = (-reach..=reach).map(weight).collect();
    let total: f32 = raw.iter().sum();
    raw.iter().map(|w| w / total).collect()
}

pub(crate) fn resample_scale(scale: Option<[f32; 2]>, src: [u32; 2], out: [u32; 2]) -> [f32; 2] {
    scale.unwrap_or([0, 1].map(|axis| src[axis] as f32 / out[axis].max(1) as f32))
}

pub(crate) fn directional_steps(angle: f32, length: f32) -> (u32, [f32; 2]) {
    let samples = length.ceil() as u32 + 1;
    let spacing = if samples > 1 { length / (samples - 1) as f32 } else { 0.0 };
    let radians = angle.to_radians();
    (samples, [radians.cos() * spacing, radians.sin() * spacing])
}

pub(crate) fn bilateral_space(radius: u32) -> Vec<f32> {
    let sigma = (radius as f32 / 2.0).max(0.5);
    let reach = radius as i32;
    (-reach..=reach).map(|i| (-((i * i) as f32) / (2.0 * sigma * sigma)).exp()).collect()
}

pub(crate) fn dab_tiles(dabs: &[Dab], size: [u32; 2]) -> (Vec<u32>, Vec<u32>, usize) {
    let [tiles_x, tiles_y] = size.map(|side| side.div_ceil(DAB_TILE) as usize);
    let mut lists = vec![Vec::new(); tiles_x * tiles_y];
    for (i, dab) in dabs.iter().enumerate() {
        let [across, down] = dab.tiles(size);
        for ty in down {
            for tx in across.clone() {
                lists[ty as usize * tiles_x + tx as usize].push(i as u32);
            }
        }
    }
    let starts = std::iter::once(0).chain(lists.iter().scan(0, |end, list| {
        *end += list.len() as u32;
        Some(*end)
    }));
    (starts.collect(), lists.concat(), tiles_x)
}

pub(crate) fn stamp(mut p: Pixel, dab: &Dab, x: usize, y: usize) -> Pixel {
    let (dx, dy) = (x as f32 + 0.5 - dab.at[0], y as f32 + 0.5 - dab.at[1]);
    let d = (dx * dx + dy * dy).sqrt() / dab.radius;
    if d >= 1.0 {
        return p;
    }
    let fall = if d <= dab.hardness { 1.0 } else { 1.0 - (d - dab.hardness) / (1.0 - dab.hardness).max(1e-6) };
    let w = fall * fall * (3.0 - 2.0 * fall) * dab.opacity;
    for (value, colour) in p[..3].iter_mut().zip(dab.colour) {
        *value += colour * w;
    }
    p[3] = (p[3] + w).min(1.0);
    p
}

pub(crate) type Stop<'a> = &'a (dyn Fn() -> bool + Sync);

/// Runs one host kernel on the CPU over `src` (and `aux`), both `size` pixels in rows, for tests
/// that compare another backend with the CPU evaluator. `None` when an image is not `size`.
#[cfg(feature = "testing")]
pub fn run_on_cpu(kernel: &HostKernel, src: &[Pixel], aux: Option<&[Pixel]>, size: [u32; 2]) -> Option<Vec<Pixel>> {
    let pixels = size[0] as usize * size[1] as usize;
    if src.len() != pixels || aux.is_some_and(|aux| aux.len() != pixels) {
        return None;
    }
    let mut out = vec![CLEAR; pixels];
    let image = |pixels| Image { size, pixels };
    run(kernel, image(src), aux.map(image), size, &mut out, &|| false);
    Some(out)
}

pub(crate) fn run(kernel: &HostKernel, src: Image, aux: Option<Image>, size: [u32; 2], out: &mut [Pixel], stop: Stop) -> bool {
    let top = aux.unwrap_or(Image { size, pixels: &[] });
    let width = size[0] as usize;
    match kernel {
        HostKernel::Blur { shape, radius } => {
            let [x, y] = radius.map(|r| blur_taps(*shape, r));
            convolve_separable(src, &x, &y, width, out, stop);
        }
        HostKernel::Convolve { taps: Taps::Separable { x, y } } => convolve_separable(src, x, y, width, out, stop),
        HostKernel::Convolve { taps: Taps::Full { width: side, weights } } => convolve_full(src, *side as usize, weights, width, out, stop),
        HostKernel::Resample { filter, scale } => resample(src, *filter, resample_scale(*scale, src.size, size), size, out, stop),
        HostKernel::Warp { amount } => each_pixel(src, out, width, stop, |x, y, _| {
            let d = top.at(x as isize, y as isize);
            bilinear(src, x as f32 + amount[0] * d[0], y as f32 + amount[1] * d[1])
        }),
        HostKernel::Dilate { radius } => morphology(src, *radius, f32::max, width, out, stop),
        HostKernel::Erode { radius } => morphology(src, *radius, f32::min, width, out, stop),
        HostKernel::DirectionalBlur { angle, length } => {
            let (samples, step) = directional_steps(*angle, *length);
            let middle = (samples - 1) as f32 * 0.5;
            each_pixel(src, out, width, stop, |x, y, _| {
                let mut sum = CLEAR;
                for s in 0..samples {
                    let t = s as f32 - middle;
                    mul_add(&mut sum, &bilinear(src, x as f32 + step[0] * t, y as f32 + step[1] * t), 1.0);
                }
                sum.map(|v| v * (1.0 / samples as f32))
            });
        }
        HostKernel::Bilateral { radius, tolerance } => {
            let (space, range) = (bilateral_space(*radius), 1.0 / (2.0 * tolerance * tolerance));
            let (reach, height) = (*radius as usize, src.size[1] as usize);
            each_pixel(src, out, width, stop, |x, y, centre| {
                let (mut sum, mut total) = (CLEAR, 0.0);
                for (from, wy) in (y as isize - reach as isize..).zip(&space).filter(|(from, _)| (0..height as isize).contains(from)) {
                    let row = src.row(from as usize);
                    for (p, wx) in (x as isize - reach as isize..).zip(&space).filter_map(|(at, w)| Some((row.get(usize::try_from(at).ok()?)?, w))) {
                        let d = (0..3).map(|c| (p[c] - centre[c]) * (p[c] - centre[c])).sum::<f32>();
                        let w = wx * wy * (-d * range).exp();
                        mul_add(&mut sum, p, w);
                        total += w;
                    }
                }
                sum.map(|v| v / total)
            });
        }
        HostKernel::Splat { dabs } => {
            let (starts, indices, tiles_x) = dab_tiles(dabs, size);
            each_row(
                out,
                width,
                stop,
                || (),
                |_, y, row| {
                    let tile_row = (y / DAB_TILE as usize) * tiles_x;
                    for (x, (o, p)) in row.iter_mut().zip(src.row(y)).enumerate() {
                        let tile = tile_row + x / DAB_TILE as usize;
                        *o = indices[starts[tile] as usize..starts[tile + 1] as usize].iter().fold(*p, |p, i| stamp(p, &dabs[*i as usize], x, y));
                    }
                },
            );
        }
        HostKernel::Flow { levels, radius, iterations } => return flow::run([*levels, *radius, *iterations], src, top, size, out, stop),
        HostKernel::Map(m) => {
            let clear = vec![CLEAR; width];
            each_row(out, width, stop, map::Regs::default, |regs, y, row| {
                map::row(m, src.row(y), top.pixels.get(y * width..(y + 1) * width).unwrap_or(&clear), y, Some(src), regs, row)
            });
        }
        HostKernel::Blend { .. }
        | HostKernel::HslRange { .. }
        | HostKernel::Noise { .. }
        | HostKernel::Curves { .. }
        | HostKernel::Matrix { .. }
        | HostKernel::ToLinear
        | HostKernel::ToSrgb
        | HostKernel::Transfer { .. }
        | HostKernel::BrightnessCurve { .. }
        | HostKernel::Dither { .. }
        | HostKernel::LightAlpha => {
            let clear = vec![CLEAR; width];
            each_row(out, width, stop, map::Regs::default, |regs, y, row| {
                pointwise::row(kernel, src.row(y), top.pixels.get(y * width..(y + 1) * width).unwrap_or(&clear), y, regs, row)
            });
        }
    }
    !stop()
}

fn rows_per_task(width: usize) -> usize {
    (MIN_TASK_PIXELS / width.max(1)).max(1)
}

fn each_row<S>(
    out: &mut [Pixel],
    width: usize,
    stop: Stop,
    init: impl Fn() -> S + Sync + Send,
    f: impl Fn(&mut S, usize, &mut [Pixel]) + Sync + Send,
) {
    if width == 0 {
        return;
    }
    out.par_chunks_mut(width).enumerate().with_min_len(rows_per_task(width)).for_each_init(init, |state, (y, row)| {
        if !stop() {
            f(state, y, row);
        }
    });
}

fn each_pixel(src: Image, out: &mut [Pixel], width: usize, stop: Stop, f: impl Fn(usize, usize, Pixel) -> Pixel + Sync + Send) {
    each_row(
        out,
        width,
        stop,
        || (),
        |_, y, row| {
            let held = src.row(y);
            for (x, (o, p)) in row.iter_mut().zip(held).enumerate() {
                *o = f(x, y, *p);
            }
        },
    );
}

fn mul_add(acc: &mut Pixel, p: &Pixel, w: f32) {
    for c in 0..4 {
        acc[c] += p[c] * w;
    }
}

fn convolve_row(row: &[Pixel], taps: &[f32], padded: &mut Vec<Pixel>, out: &mut [Pixel]) {
    let reach = taps.len() / 2;
    padded.clear();
    padded.resize(reach, CLEAR);
    padded.extend_from_slice(row);
    padded.resize(row.len() + 2 * reach, CLEAR);
    out.fill(CLEAR);
    for (k, w) in taps.iter().enumerate() {
        out.iter_mut().zip(&padded[k..]).for_each(|(o, p)| mul_add(o, p, *w));
    }
}

fn convolve_separable(src: Image, x: &[f32], y: &[f32], width: usize, out: &mut [Pixel], stop: Stop) {
    let mut across = vec![CLEAR; out.len()];
    each_row(&mut across, width, stop, Vec::new, |padded, row_y, row| convolve_row(src.row(row_y), x, padded, row));
    let height = out.len() / width.max(1);
    let reach = y.len() / 2;
    each_row(
        out,
        width,
        stop,
        || (),
        |_, row_y, row| {
            row.fill(CLEAR);
            for (k, w) in y.iter().enumerate() {
                let Some(from) = (row_y + k).checked_sub(reach).filter(|from| *from < height) else { continue };
                row.iter_mut().zip(&across[from * width..(from + 1) * width]).for_each(|(o, p)| mul_add(o, p, *w));
            }
        },
    );
}

fn convolve_full(src: Image, side: usize, weights: &[f32], width: usize, out: &mut [Pixel], stop: Stop) {
    let rows = weights.len() / side.max(1);
    let (reach_x, reach_y) = (side / 2, rows / 2);
    let height = src.size[1] as usize;
    each_row(out, width, stop, Vec::new, |padded: &mut Vec<Pixel>, row_y, row| {
        row.fill(CLEAR);
        for (ky, line) in weights.chunks_exact(side).enumerate() {
            let Some(from) = (row_y + ky).checked_sub(reach_y).filter(|from| *from < height) else { continue };
            padded.clear();
            padded.resize(reach_x, CLEAR);
            padded.extend_from_slice(src.row(from));
            padded.resize(width + 2 * reach_x, CLEAR);
            for (kx, w) in line.iter().enumerate() {
                row.iter_mut().zip(&padded[kx..]).for_each(|(o, p)| mul_add(o, p, *w));
            }
        }
    });
}

fn morphology(src: Image, radius: [u32; 2], pick: fn(f32, f32) -> f32, width: usize, out: &mut [Pixel], stop: Stop) {
    let [reach_x, reach_y] = radius.map(|r| r as usize);
    let height = out.len() / width.max(1);
    let fold = |into: &mut Pixel, p: &Pixel| *into = [0, 1, 2, 3].map(|c| pick(into[c], p[c]));
    let mut across = vec![CLEAR; out.len()];
    each_row(
        &mut across,
        width,
        stop,
        || (),
        |_, y, row| {
            let held = src.row(y);
            for (x, o) in row.iter_mut().enumerate() {
                let window = &held[x.saturating_sub(reach_x)..(x + reach_x + 1).min(width)];
                *o = window[0];
                window[1..].iter().for_each(|p| fold(o, p));
            }
        },
    );
    each_row(
        out,
        width,
        stop,
        || (),
        |_, y, row| {
            let (first, end) = (y.saturating_sub(reach_y), (y + reach_y + 1).min(height));
            row.copy_from_slice(&across[first * width..(first + 1) * width]);
            for from in first + 1..end {
                row.iter_mut().zip(&across[from * width..(from + 1) * width]).for_each(|(o, p)| fold(o, p));
            }
        },
    );
}

pub(crate) fn filter_weight(filter: Filter, d: f32) -> f32 {
    let d = d.abs();
    match filter {
        Filter::Bilinear => (1.0 - d).max(0.0),
        Filter::Bicubic if d < 1.0 => (1.5 * d - 2.5) * d * d + 1.0,
        Filter::Bicubic if d < 2.0 => ((-0.5 * d + 2.5) * d - 4.0) * d + 2.0,
        Filter::Bicubic => 0.0,
    }
}

fn support(filter: Filter) -> f32 {
    match filter {
        Filter::Bilinear => 1.0,
        Filter::Bicubic => 2.0,
    }
}

struct AxisTaps {
    first: usize,
    weights: Vec<f32>,
}

fn axis_taps(filter: Filter, scale: f32, out_len: usize, src_len: usize) -> Vec<AxisTaps> {
    let widen = scale.max(1.0);
    let reach = support(filter) * widen;
    (0..out_len)
        .map(|i| {
            let centre = (i as f32 + 0.5) * scale - 0.5;
            let first = (centre - reach).floor() as isize + 1;
            let last = (centre + reach).ceil() as isize - 1;
            let raw: Vec<(isize, f32)> = (first..=last).map(|s| (s, filter_weight(filter, (s as f32 - centre) / widen))).collect();
            let total: f32 = raw.iter().map(|(_, w)| w).sum();
            let inside: Vec<(isize, f32)> = raw.into_iter().filter(|(s, _)| (0..src_len as isize).contains(s)).collect();
            let start = inside.iter().position(|(_, w)| *w != 0.0).unwrap_or(inside.len());
            let end = inside.iter().rposition(|(_, w)| *w != 0.0).map_or(start, |last| last + 1);
            let held = &inside[start..end];
            AxisTaps { first: held.first().map_or(0, |(s, _)| *s as usize), weights: held.iter().map(|(_, w)| w / total).collect() }
        })
        .collect()
}

fn resample(src: Image, filter: Filter, scale: [f32; 2], size: [u32; 2], out: &mut [Pixel], stop: Stop) {
    let [width, height] = size.map(|side| side as usize);
    let [src_width, src_height] = src.size.map(|side| side as usize);
    let (across_taps, down_taps) = (axis_taps(filter, scale[0], width, src_width), axis_taps(filter, scale[1], height, src_height));
    let mut across = vec![CLEAR; width * src_height];
    each_row(
        &mut across,
        width,
        stop,
        || (),
        |_, y, row| {
            let held = src.row(y);
            for (o, taps) in row.iter_mut().zip(&across_taps) {
                *o = CLEAR;
                taps.weights.iter().zip(&held[taps.first..]).for_each(|(w, p)| mul_add(o, p, *w));
            }
        },
    );
    let clamp = filter == Filter::Bicubic;
    each_row(
        out,
        width,
        stop,
        || (),
        |_, y, row| {
            row.fill(CLEAR);
            let taps = &down_taps[y];
            for (k, w) in taps.weights.iter().enumerate() {
                let from = taps.first + k;
                row.iter_mut().zip(&across[from * width..(from + 1) * width]).for_each(|(o, p)| mul_add(o, p, *w));
            }
            if clamp {
                row.iter_mut().for_each(|p| *p = if p[3] > 0.0 { p.map(|v| v.max(0.0)) } else { CLEAR });
            }
        },
    );
}

fn bilinear(src: Image, x: f32, y: f32) -> Pixel {
    let [w, h] = src.size.map(|side| side as f32);
    if !(x > -1.0 && y > -1.0 && x < w && y < h) {
        return CLEAR;
    }
    let (x0, y0) = (x.floor(), y.floor());
    let (fx, fy) = (x - x0, y - y0);
    let (x0, y0) = (x0 as isize, y0 as isize);
    let mut out = CLEAR;
    for (dx, dy, w) in [(0, 0, (1.0 - fx) * (1.0 - fy)), (1, 0, fx * (1.0 - fy)), (0, 1, (1.0 - fx) * fy), (1, 1, fx * fy)] {
        mul_add(&mut out, &src.at(x0 + dx, y0 + dy), w);
    }
    out
}
