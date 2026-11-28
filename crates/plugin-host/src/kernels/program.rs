use std::sync::Arc;

use craft_plugin::{Blend, Cull, Draw, Layout, PlanData, PlanImage};

use super::gpu::{Lowered, StepImage, lower};

/// A GPU plan lowered for an app's executor: every host kernel is a WGSL step, every image a slot.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GpuProgram {
    pub padding: [u32; 4],
    pub images: Vec<[u32; 2]>,
    pub buffers: Vec<GpuBytes>,
    pub textures: Vec<GpuPicture>,
    pub layers: Vec<String>,
    pub sources: Vec<f64>,
    pub passes: Vec<GpuPass>,
}

/// One storage buffer of a program, named by its cache key or `#<index>` for inline data.
#[derive(Clone, Debug, PartialEq)]
pub struct GpuBytes {
    pub name: String,
    pub bytes: Arc<[u8]>,
}

/// One cached RGBA8 texture of a program.
#[derive(Clone, Debug, PartialEq)]
pub struct GpuPicture {
    pub name: String,
    pub size: [u32; 2],
    pub bytes: Arc<[u8]>,
}

/// One dispatch or draw. `host` holds the WGSL of a host kernel step; `None` runs the plugin's own shader.
#[derive(Clone, Debug, PartialEq)]
pub struct GpuPass {
    pub kernel: String,
    pub src: GpuSlot,
    pub aux: Option<GpuSlot>,
    pub out: GpuSlot,
    pub f: Vec<f32>,
    pub u: Vec<u32>,
    pub data: Vec<f32>,
    pub draw: Option<GpuDraw>,
    pub host: Option<String>,
}

/// A rasterised pass: buffer indices, vertex layouts and fixed-function state.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct GpuDraw {
    pub vertices: usize,
    pub layout: Vec<u32>,
    pub indices: Option<usize>,
    pub instances: Option<usize>,
    pub instance_layout: Vec<u32>,
    pub count: Option<u32>,
    pub depth: bool,
    pub blend: Blend,
    pub cull: Cull,
    pub clear: bool,
}

/// Where a pass reads or writes. Lowering temporaries are `Scratch` slots after the plan's own images.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GpuSlot {
    Source,
    Output,
    Scratch(usize),
    Texture(usize),
    Layer(usize),
    SourceAt(usize),
}

impl GpuProgram {
    /// Lowers a layout's GPU plan for a `grid` (the unpadded frame). `Ok(None)` when the layout has no
    /// GPU plan; `Err` names why the plan cannot run: it fails validation, reads other source frames
    /// without `reads_other_frames`, or names a cache key `cached` does not hold.
    pub fn from_layout(
        layout: Layout,
        grid: [u32; 2],
        reads_other_frames: bool,
        cached: impl Fn(&str) -> Option<Arc<[u8]>>,
    ) -> Result<Option<GpuProgram>, String> {
        let Some(plan) = layout.gpu else { return Ok(None) };
        let [left, top, right, bottom] = layout.padding;
        let frame = [grid[0].saturating_add(left).saturating_add(right), grid[1].saturating_add(top).saturating_add(bottom)];
        plan.validate(frame)
            .and_then(|()| {
                if plan.sources.is_empty() || reads_other_frames {
                    Ok(())
                } else {
                    Err("the plan reads source frames at other times; declare `.reads_other_frames()` on the effect".to_string())
                }
            })
            .map_err(|why| format!("the GPU plan was refused: {why}"))?;
        let (lowered, temps) = lower(&plan, frame);
        let mut images = plan.images.clone();
        let first_temp = images.len();
        images.extend(temps);
        let place = |image: StepImage| match image {
            StepImage::Plan(image) => slot(image),
            StepImage::Temp(index) => GpuSlot::Scratch(first_temp + index),
        };
        let passes = lowered
            .into_iter()
            .map(|step| match step {
                Lowered::Plugin(pass) => GpuPass {
                    kernel: pass.kernel.clone(),
                    src: slot(pass.src),
                    aux: pass.aux.map(slot),
                    out: slot(pass.out),
                    f: pass.f.clone(),
                    u: pass.u.clone(),
                    data: Vec::new(),
                    draw: pass.draw.clone().map(draw),
                    host: None,
                },
                Lowered::Host(step) => GpuPass {
                    kernel: step.entry.to_string(),
                    src: place(step.src),
                    aux: step.aux.map(place),
                    out: place(step.out),
                    f: step.f,
                    u: step.u,
                    data: step.data,
                    draw: None,
                    host: Some(step.wgsl),
                },
            })
            .collect();
        let cached = |key: &str| cached(key).ok_or_else(|| format!("the GPU plan names {key:?}, which is not in the plugin's cache"));
        let buffers = plan
            .buffers
            .into_iter()
            .enumerate()
            .map(|(index, data)| {
                Ok(match data {
                    PlanData::Cache(key) => GpuBytes { bytes: cached(&key)?, name: key },
                    PlanData::Floats(values) => GpuBytes { name: format!("#{index}"), bytes: values.iter().flat_map(|v| v.to_le_bytes()).collect() },
                    PlanData::Indices(values) => GpuBytes { name: format!("#{index}"), bytes: values.iter().flat_map(|v| v.to_le_bytes()).collect() },
                })
            })
            .collect::<Result<_, String>>()?;
        let textures = plan
            .textures
            .into_iter()
            .map(|texture| Ok(GpuPicture { bytes: cached(&texture.key)?, name: texture.key, size: texture.size }))
            .collect::<Result<_, String>>()?;
        Ok(Some(GpuProgram { padding: layout.padding, images, buffers, textures, layers: plan.layers, sources: plan.sources, passes }))
    }
}

fn slot(image: PlanImage) -> GpuSlot {
    match image {
        PlanImage::Source => GpuSlot::Source,
        PlanImage::Output => GpuSlot::Output,
        PlanImage::Scratch(index) => GpuSlot::Scratch(index as usize),
        PlanImage::Texture(index) => GpuSlot::Texture(index as usize),
        PlanImage::Layer(index) => GpuSlot::Layer(index as usize),
        PlanImage::SourceAt(index) => GpuSlot::SourceAt(index as usize),
    }
}

fn draw(draw: Draw) -> GpuDraw {
    GpuDraw {
        vertices: draw.vertices as usize,
        layout: draw.layout,
        indices: draw.indices.map(|index| index as usize),
        instances: draw.instances.map(|index| index as usize),
        instance_layout: draw.instance_layout,
        count: draw.count,
        depth: draw.depth,
        blend: draw.blend,
        cull: draw.cull,
        clear: draw.clear,
    }
}
