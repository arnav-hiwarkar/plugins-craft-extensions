use std::fmt::Write;
use std::sync::{Mutex, PoisonError};

use craft_plugin::{BlendMode, Encoding, Filter, HostKernel, Map, Measure, Negatives, Op as MapOp, Plan, PlanImage, PlanPass, Taps};

use super::flow::{FlowOp, Slot, flow_steps};
use super::fuse::{Fused, Op, Ref, Step, live_after, steps};
use super::{bilateral_space, blur_taps, dab_tiles, directional_steps, resample_scale};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepImage {
    Plan(PlanImage),
    Temp(usize),
}

#[derive(Clone, Debug, PartialEq)]
pub struct GpuStep {
    pub entry: &'static str,
    pub src: StepImage,
    pub aux: Option<StepImage>,
    pub out: StepImage,
    pub f: Vec<f32>,
    pub u: Vec<u32>,
    pub data: Vec<f32>,
    pub wgsl: String,
    /// Fingerprint of `wgsl` and `entry` (FNV-1a), stable across frames for the same step. An app may
    /// look pipelines up by it, but must still compare `wgsl` and `entry` before reusing one: a 64-bit
    /// digest can collide. Library kernels (empty `wgsl`) get a distinct key per entry point.
    pub key: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Lowered<'a> {
    Plugin(&'a PlanPass),
    Host(GpuStep),
}

pub fn lower(plan: &Plan, frame: [u32; 2]) -> (Vec<Lowered<'_>>, Vec<[u32; 2]>) {
    let size = |image: PlanImage| plan.size_of(image, frame).unwrap_or(frame);
    let mut temps = Vec::new();
    let mut lowered = Vec::new();
    let steps = steps(plan, frame);
    let mut at = 0;
    while at < steps.len() {
        if let (Step::Single(index), Some(Step::Fused(fused))) = (&steps[at], steps.get(at + 1))
            && let Some(step) = resampled_input(plan, &plan.passes[*index], fused, size)
        {
            lowered.push(Lowered::Host(step));
            at += 2;
            continue;
        }
        let step = &steps[at];
        at += 1;
        match step {
            Step::Fused(fused) => lowered.push(Lowered::Host(pointwise(fused, None, Vec::new()))),
            Step::Single(index) => {
                let index = *index;
                let pass = &plan.passes[index];
                let Some(kernel) = &pass.host else {
                    lowered.push(Lowered::Plugin(pass));
                    continue;
                };
                let (src, out) = (StepImage::Plan(pass.src), StepImage::Plan(pass.out));
                let aux = pass.aux.map(StepImage::Plan);
                let step = |entry, f, u, data| GpuStep { entry, src, aux, out, f, u, data, wgsl: String::new(), key: fingerprint("", entry) };
                let mut two_steps = |[across, down]: [GpuStep; 2]| {
                    let out_size = size(pass.out);
                    let temp = StepImage::Temp(temps.iter().position(|known| *known == out_size).unwrap_or_else(|| {
                        temps.push(out_size);
                        temps.len() - 1
                    }));
                    vec![GpuStep { out: temp, ..across }, GpuStep { src: temp, ..down }]
                };
                let separable = |x: Vec<f32>, y: Vec<f32>| {
                    [step("craft_convolve_x", Vec::new(), vec![x.len() as u32], x), step("craft_convolve_y", Vec::new(), vec![y.len() as u32], y)]
                };
                let morphology = |radius: &[u32; 2], erode: u32| {
                    [0, 1].map(|axis| step("craft_morphology", Vec::new(), vec![radius[axis as usize], erode, axis], Vec::new()))
                };
                let steps: Vec<GpuStep> = match kernel {
                    HostKernel::Blur { shape, radius } => {
                        let [x, y] = radius.map(|r| blur_taps(*shape, r));
                        two_steps(separable(x, y))
                    }
                    HostKernel::Convolve { taps: Taps::Separable { x, y } } => two_steps(separable(x.clone(), y.clone())),
                    HostKernel::Dilate { radius } => two_steps(morphology(radius, 0)),
                    HostKernel::Erode { radius } => two_steps(morphology(radius, 1)),
                    HostKernel::DirectionalBlur { angle, length } => {
                        let (samples, [dx, dy]) = directional_steps(*angle, *length);
                        vec![step("craft_directional_blur", vec![dx, dy, 1.0 / samples as f32], vec![samples], Vec::new())]
                    }
                    HostKernel::Bilateral { radius, tolerance } => {
                        let range = 1.0 / (2.0 * tolerance * tolerance);
                        vec![step("craft_bilateral", vec![range], vec![*radius], bilateral_space(*radius))]
                    }
                    HostKernel::Splat { dabs } => {
                        let (starts, indices, tiles_x) = dab_tiles(dabs, size(pass.out));
                        let (index_base, dab_base) = (starts.len(), starts.len() + indices.len());
                        let mut data: Vec<f32> = starts.into_iter().chain(indices).map(|v| v as f32).collect();
                        data.extend(
                            dabs.iter().flat_map(|d| [d.at[0], d.at[1], d.radius, d.colour[0], d.colour[1], d.colour[2], d.opacity, d.hardness]),
                        );
                        vec![step("craft_splat", Vec::new(), vec![tiles_x as u32, index_base as u32, dab_base as u32], data)]
                    }
                    HostKernel::Convolve { taps: Taps::Full { width, weights } } => {
                        let rows = weights.len() as u32 / (*width).max(1);
                        vec![step("craft_convolve_full", Vec::new(), vec![*width, rows], weights.clone())]
                    }
                    HostKernel::Resample { filter, scale } => {
                        let filter = u32::from(*filter == Filter::Bicubic);
                        vec![step("craft_resample", resample_scale(*scale, size(pass.src), size(pass.out)).to_vec(), vec![filter], Vec::new())]
                    }
                    HostKernel::Warp { amount } => vec![step("craft_warp", amount.to_vec(), Vec::new(), Vec::new())],
                    HostKernel::Flow { levels, radius, iterations } => {
                        let (flow, sizes) = flow_steps(size(pass.out), *levels, *iterations);
                        let places: Vec<StepImage> = sizes
                            .iter()
                            .enumerate()
                            .map(|(at, wanted)| {
                                let nth = sizes[..at].iter().filter(|size| *size == wanted).count();
                                let found = temps.iter().enumerate().filter(|(_, known)| *known == wanted).nth(nth).map(|(index, _)| index);
                                StepImage::Temp(found.unwrap_or_else(|| {
                                    temps.push(*wanted);
                                    temps.len() - 1
                                }))
                            })
                            .collect();
                        let place = |slot: Slot| match slot {
                            Slot::From => src,
                            Slot::To => aux.unwrap_or(src),
                            Slot::Temp(index) => places[index],
                            Slot::Out => out,
                        };
                        let sized = |slot: Slot| match slot {
                            Slot::Temp(index) => sizes[index],
                            _ => size(pass.out),
                        };
                        flow.into_iter()
                            .map(|part| {
                                let (entry, f, u) = match part.op {
                                    FlowOp::Pack => ("craft_flow_pack", Vec::new(), Vec::new()),
                                    FlowOp::Reduce => ("craft_resample", resample_scale(None, sized(part.src), sized(part.out)).to_vec(), vec![0]),
                                    FlowOp::Gradient => ("craft_flow_gradient", Vec::new(), Vec::new()),
                                    FlowOp::Track(init) => ("craft_flow_track", Vec::new(), vec![*radius, init as u32]),
                                };
                                GpuStep {
                                    entry,
                                    src: place(part.src),
                                    aux: part.aux.map(place),
                                    out: place(part.out),
                                    f,
                                    u,
                                    data: Vec::new(),
                                    wgsl: String::new(),
                                    key: fingerprint("", entry),
                                }
                            })
                            .collect()
                    }
                    pointwise_kernel => {
                        let op = Op { kernel: pointwise_kernel, src: Ref::Input(0), aux: pass.aux.map(|_| Ref::Input(1)) };
                        let single = Fused {
                            passes: index..index + 1,
                            inputs: std::iter::once(pass.src).chain(pass.aux).collect(),
                            out: pass.out,
                            ops: vec![op],
                        };
                        vec![pointwise(&single, None, Vec::new())]
                    }
                };
                lowered.extend(steps.into_iter().map(Lowered::Host));
            }
        }
    }
    let steps = lowered.iter().filter(|step| matches!(step, Lowered::Host(_))).count();
    crate::measure::add(|live| &live.gpu_steps, steps as u64);
    (lowered, temps)
}

fn resampled_input(plan: &Plan, resample: &PlanPass, fused: &Fused, size: impl Fn(PlanImage) -> [u32; 2]) -> Option<GpuStep> {
    let Some(HostKernel::Resample { filter, scale }) = &resample.host else { return None };
    let slot = fused.inputs.iter().position(|image| *image == resample.out)?;
    if live_after(&plan.passes[fused.passes.end..], resample.out) {
        return None;
    }
    let mut step = pointwise(fused, Some((slot, *filter)), resample_scale(*scale, size(resample.src), size(resample.out)).to_vec());
    if slot == 0 {
        step.src = StepImage::Plan(resample.src);
    } else {
        step.aux = Some(StepImage::Plan(resample.src));
    }
    Some(step)
}

fn pointwise(fused: &Fused, resampled: Option<(usize, Filter)>, f: Vec<f32>) -> GpuStep {
    let mut data = Vec::new();
    let ops = fused
        .ops
        .iter()
        .map(|op| {
            let at = data.len();
            let form = match op.kernel {
                HostKernel::Blend { mode, amount } => {
                    data.push(*amount);
                    Form::Blend(*mode)
                }
                HostKernel::Curves { table } => {
                    data.push(table.len() as f32);
                    data.extend(table.iter().flatten());
                    Form::Curves
                }
                HostKernel::Matrix { rows } => {
                    data.extend(rows.iter().flatten());
                    Form::Matrix
                }
                HostKernel::ToLinear => Form::ToLinear,
                HostKernel::ToSrgb => Form::ToSrgb,
                HostKernel::Transfer { to, negatives } => Form::Transfer(*to, *negatives),
                HostKernel::BrightnessCurve { measure, curve, range } => {
                    data.extend([f32::from(*measure == Measure::Luma), curve.len() as f32, *range].into_iter().chain(curve.iter().copied()));
                    Form::BrightnessCurve
                }
                HostKernel::Dither { seed, origin } => {
                    data.extend([*seed, origin[0] as u32, origin[1] as u32].into_iter().flat_map(halves));
                    Form::Dither
                }
                HostKernel::Noise { scale, octaves, seed, origin } => {
                    data.extend([1.0 / scale, *octaves as f32]);
                    data.extend([*seed, origin[0] as u32, origin[1] as u32].into_iter().flat_map(halves));
                    Form::Noise
                }
                HostKernel::HslRange { hue, saturation, lightness, softness } => {
                    data.extend(hue.iter().chain(saturation).chain(lightness).chain([softness]));
                    Form::HslRange
                }
                HostKernel::LightAlpha => Form::LightAlpha,
                HostKernel::Map(map) => {
                    map_data(map, &mut data);
                    Form::Map(map.code.clone())
                }
                HostKernel::Blur { .. }
                | HostKernel::Resample { .. }
                | HostKernel::Convolve { .. }
                | HostKernel::Warp { .. }
                | HostKernel::Dilate { .. }
                | HostKernel::Erode { .. }
                | HostKernel::DirectionalBlur { .. }
                | HostKernel::Bilateral { .. }
                | HostKernel::Splat { .. }
                | HostKernel::Flow { .. } => Form::Keep,
            };
            Piece { form, src: op.src, aux: op.aux, at }
        })
        .collect();
    let (wgsl, key) = shader(Shape { inputs: fused.inputs.len(), resampled, ops });
    GpuStep {
        entry: "craft_pointwise",
        src: StepImage::Plan(fused.inputs[0]),
        aux: fused.inputs.get(1).copied().map(StepImage::Plan),
        out: StepImage::Plan(fused.out),
        f,
        u: Vec::new(),
        data,
        wgsl,
        key,
    }
}

#[derive(Clone, Debug, PartialEq)]
enum Form {
    Blend(BlendMode),
    Curves,
    Matrix,
    ToLinear,
    ToSrgb,
    Transfer(Encoding, Negatives),
    BrightnessCurve,
    Dither,
    Noise,
    HslRange,
    LightAlpha,
    Map(Vec<MapOp>),
    Keep,
}

#[derive(Clone, Debug, PartialEq)]
struct Piece {
    form: Form,
    src: Ref,
    aux: Option<Ref>,
    at: usize,
}

#[derive(Clone, Debug, PartialEq)]
struct Shape {
    inputs: usize,
    resampled: Option<(usize, Filter)>,
    ops: Vec<Piece>,
}

struct Kept {
    shape: Shape,
    wgsl: String,
    key: u64,
    used: u64,
}

const KEPT_SHADERS: usize = 64;

static SHADERS: Mutex<(u64, Vec<Kept>)> = Mutex::new((0, Vec::new()));

fn shader(shape: Shape) -> (String, u64) {
    let mut kept = SHADERS.lock().unwrap_or_else(PoisonError::into_inner);
    let (clock, shaders) = &mut *kept;
    *clock += 1;
    if let Some(found) = shaders.iter_mut().find(|kept| kept.shape == shape) {
        found.used = *clock;
        return (found.wgsl.clone(), found.key);
    }
    crate::measure::add(|live| &live.wgsl_builds, 1);
    let wgsl = source(&shape);
    let key = fingerprint(&wgsl, "craft_pointwise");
    if shaders.len() >= KEPT_SHADERS
        && let Some(oldest) = shaders.iter().enumerate().min_by_key(|(_, kept)| kept.used).map(|(at, _)| at)
    {
        shaders.swap_remove(oldest);
    }
    shaders.push(Kept { shape, wgsl: wgsl.clone(), key, used: *clock });
    (wgsl, key)
}

fn source(shape: &Shape) -> String {
    let mut wgsl = String::from("@compute @workgroup_size(16, 16)\nfn craft_pointwise(@builtin(global_invocation_id) id: vec3<u32>) {\n");
    wgsl.push_str("    if (!inside_out(id.xy)) { return; }\n    let p = vec2<i32>(id.xy);\n");
    for (slot, texture) in ["src", "aux"].into_iter().enumerate().take(shape.inputs) {
        let _ = match shape.resampled {
            Some((at, filter)) if at == slot => {
                let bicubic = filter == Filter::Bicubic;
                writeln!(wgsl, "    let i{slot} = craft_resampled({texture}, p, vec2<f32>(pass_f(0u), pass_f(1u)), {bicubic});")
            }
            _ => writeln!(wgsl, "    let i{slot} = texel({texture}, p);"),
        };
    }
    for (k, piece) in shape.ops.iter().enumerate() {
        let (v, t, at) = (value(piece.src), piece.aux.map_or_else(|| "vec4<f32>(0.0)".to_string(), value), piece.at);
        let expr = match &piece.form {
            Form::Blend(mode) => format!("craft_amount({v}, {}, craft_data({at}u))", blended(*mode, &v, &t)),
            Form::Curves => format!("craft_curves({at}u, {v})"),
            Form::Matrix => format!("craft_matrix({at}u, {v})"),
            Form::ToLinear => format!("craft_linear({v})"),
            Form::ToSrgb => format!("craft_srgb({v})"),
            Form::Transfer(to, negatives) => {
                let (curve, slope) = match to {
                    Encoding::Linear => ("craft_linear", "1.0 / 12.92"),
                    Encoding::Srgb => ("craft_srgb", "12.92"),
                };
                match negatives {
                    Negatives::Mirror => format!("{curve}({v})"),
                    Negatives::Linear => format!("craft_linear_below_zero({v}, {curve}({v}), {slope})"),
                }
            }
            Form::BrightnessCurve => format!("craft_brightness_curve({at}u, {v})"),
            Form::Dither => format!("craft_dither({at}u, {v}, id.xy)"),
            Form::Noise => format!("craft_noise({at}u, id.xy)"),
            Form::HslRange => format!("craft_hsl_range({at}u, {v})"),
            Form::LightAlpha => format!("craft_light_alpha({v})"),
            Form::Map(code) => map_source(&mut wgsl, code, k, &v, &t, at),
            Form::Keep => v,
        };
        let _ = writeln!(wgsl, "    let v{k} = {expr};");
    }
    let _ = writeln!(wgsl, "    store(id.xy, v{});\n}}", shape.ops.len() - 1);
    wgsl
}

fn map_data(map: &Map, data: &mut Vec<f32>) {
    let header = data.len() + 1 + 4 * map.consts.len();
    data.push(header as f32);
    data.extend(map.consts.iter().flatten());
    let mut next = header + map.tables.len();
    for table in &map.tables {
        data.push(next as f32);
        next += 1 + 4 * table.len();
    }
    for table in &map.tables {
        data.push(table.len() as f32);
        data.extend(table.iter().flatten());
    }
}

fn map_source(wgsl: &mut String, code: &[MapOp], k: usize, src: &str, aux: &str, at: usize) -> String {
    let reg = |r: u16| format!("m{k}_{r}");
    let zero = "vec4<f32>(0.0)";
    for (i, op) in code.iter().enumerate() {
        let expr = match *op {
            MapOp::Src => src.to_string(),
            MapOp::Aux => aux.to_string(),
            MapOp::Pos => "vec4<f32>(vec2<f32>(p) + 0.5, 0.0, 0.0)".to_string(),
            MapOp::Const(c) => {
                let first = at + 1 + 4 * usize::from(c);
                format!("vec4<f32>(craft_data({first}u), craft_data({}u), craft_data({}u), craft_data({}u))", first + 1, first + 2, first + 3)
            }
            MapOp::Add(a, b) => format!("{} + {}", reg(a), reg(b)),
            MapOp::Sub(a, b) => format!("{} - {}", reg(a), reg(b)),
            MapOp::Mul(a, b) => format!("{} * {}", reg(a), reg(b)),
            MapOp::Div(a, b) => {
                let (a, b) = (reg(a), reg(b));
                format!("select({a} / {b}, {zero}, {b} == {zero})")
            }
            MapOp::Min(a, b) => format!("min({}, {})", reg(a), reg(b)),
            MapOp::Max(a, b) => format!("max({}, {})", reg(a), reg(b)),
            MapOp::Pow(a, b) => {
                let (a, b) = (reg(a), reg(b));
                let base = format!("select({zero}, {a}, {a} >= {zero})");
                format!("select(select(pow({base}, {b}), {zero}, {base} == {zero}), vec4<f32>(1.0), {b} == {zero})")
            }
            MapOp::Step(e, x) => format!("select({zero}, vec4<f32>(1.0), {} >= {})", reg(x), reg(e)),
            MapOp::Floor(a) => format!("floor({})", reg(a)),
            MapOp::Fract(a) => {
                let a = reg(a);
                format!("{a} - floor({a})")
            }
            MapOp::Abs(a) => format!("abs({})", reg(a)),
            MapOp::Sqrt(a) => {
                let a = reg(a);
                format!("sqrt(select({zero}, {a}, {a} >= {zero}))")
            }
            MapOp::Exp(a) => format!("exp({})", reg(a)),
            MapOp::Sin(a) => format!("sin({})", reg(a)),
            MapOp::Cos(a) => format!("cos({})", reg(a)),
            MapOp::Clamp(v, lo, hi) => format!("min(max({}, {}), {})", reg(v), reg(lo), reg(hi)),
            MapOp::Mix(a, b, t) => {
                let a = reg(a);
                format!("{a} + ({} - {a}) * {}", reg(b), reg(t))
            }
            MapOp::Dot3(a, b) => format!("vec4<f32>(dot({}.xyz, {}.xyz))", reg(a), reg(b)),
            MapOp::Length2(a) => {
                let a = reg(a);
                format!("vec4<f32>(sqrt(dot({a}.xy, {a}.xy)))")
            }
            MapOp::Swizzle(a, picks) => {
                let a = reg(a);
                let lane = |pick: u8| match pick {
                    0..=3 => format!("{a}[{pick}]"),
                    5 => "1.0".to_string(),
                    _ => "0.0".to_string(),
                };
                format!("vec4<f32>({}, {}, {}, {})", lane(picks[0]), lane(picks[1]), lane(picks[2]), lane(picks[3]))
            }
            MapOp::Merge(a, b, mask) => {
                let [x, y, z, w] = [0, 1, 2, 3].map(|c| mask >> c & 1 == 1);
                format!("select({}, {}, vec4<bool>({x}, {y}, {z}, {w}))", reg(a), reg(b))
            }
            MapOp::Lut(a, table) => {
                let _ = writeln!(wgsl, "    let m{k}_{i}t = u32(craft_data(u32(craft_data({at}u)) + {table}u));");
                let curve = |c: u8| format!("craft_curve(m{k}_{i}t + 1u, u32(craft_data(m{k}_{i}t)), {c}u, {}.x)", reg(a));
                format!("vec4<f32>({}, {}, {}, {})", curve(0), curve(1), curve(2), curve(3))
            }
            MapOp::Sample(r) => {
                let _ = writeln!(wgsl, "    let m{k}_{i}q = floor(vec2<f32>(p) + 0.5 + {}.xy);", reg(r));
                format!("select({zero}, texel(src, vec2<i32>(m{k}_{i}q)), all(abs(m{k}_{i}q) < vec2<f32>(16777216.0)))")
            }
        };
        let _ = writeln!(wgsl, "    let m{k}_{i} = {expr};");
    }
    code.len().checked_sub(1).map_or_else(|| zero.to_string(), |last| format!("m{k}_{last}"))
}

fn value(r: Ref) -> String {
    match r {
        Ref::Input(i) => format!("i{i}"),
        Ref::Pass(j) => format!("v{j}"),
    }
}

fn blended(mode: BlendMode, b: &str, t: &str) -> String {
    match mode {
        BlendMode::Over => format!("{t} + {b} * (1.0 - {t}.a)"),
        BlendMode::Add => format!("{b} + {t}"),
        BlendMode::Subtract => format!("{b} - {t}"),
        BlendMode::Multiply => format!("{b} * {t}"),
        BlendMode::Screen => format!("{b} + {t} - {b} * {t}"),
        BlendMode::Overlay => format!("select(1.0 - 2.0 * (1.0 - {b}) * (1.0 - {t}), 2.0 * {b} * {t}, {b} <= vec4<f32>(0.5))"),
        BlendMode::Darken => format!("min({b}, {t})"),
        BlendMode::Lighten => format!("max({b}, {t})"),
        BlendMode::Difference => format!("abs({b} - {t})"),
        BlendMode::ScreenHdr => format!("{b} + {t} * (1.0 - clamp({b}, vec4<f32>(0.0), vec4<f32>(1.0)))"),
    }
}

fn halves(value: u32) -> [f32; 2] {
    [(value & 0xffff) as f32, (value >> 16) as f32]
}

fn fingerprint(wgsl: &str, entry: &str) -> u64 {
    wgsl.bytes()
        .chain([0xff])
        .chain(entry.bytes())
        .fold(0xcbf2_9ce4_8422_2325u64, |hash, byte| (hash ^ u64::from(byte)).wrapping_mul(0x100_0000_01b3))
}
