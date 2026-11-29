//! Runs a plugin's lowered GPU program ([`GpuProgram`]) on wgpu: the plugin's own compute kernels
//! behind a loop guard, its draw passes, and the kit's host kernels. The app supplies a
//! [`Recorder`] (its encoder and image pool) and the input images; everything else is here.

mod draw;
mod guard;
mod prelude;
mod run;
mod shaders;

use std::sync::Mutex;

pub use craft_plugin_host::kernels::GpuProgram;
pub use guard::{LoopCheck, LoopFlag};
pub use prelude::{COMMON_WGSL, FORMAT, PRELUDE};

/// GPU work the executor did, for an app's counters.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Counted {
    /// A texture uploaded from the plan, with its size in bytes.
    Upload(usize),
    /// A storage, vertex or index buffer created with contents, with its size in bytes.
    Buffer(usize),
    /// A uniform buffer, with its size in bytes.
    Uniform(usize),
    LoopFlagRead,
    Dispatch,
    Draw,
    /// One pass of a plan recorded (compute or draw).
    PluginPass,
    ShaderModule,
    ComputePipeline,
    RenderPipeline,
}

/// The app's side of a GPU frame: its command encoder and its images.
///
/// Images are [`FORMAT`] textures usable as `TEXTURE_BINDING`, `STORAGE_BINDING`, `COPY_SRC` and
/// `COPY_DST`. The app keeps any pooling or leasing in its own `Image` type.
pub trait Recorder {
    type Image: Clone;

    fn texture(image: &Self::Image) -> &wgpu::Texture;

    /// The encoder the executor records into. The app submits it.
    fn encoder(&mut self) -> &mut wgpu::CommandEncoder;

    /// A new transparent image.
    fn image(&mut self, size: [u32; 2]) -> Self::Image;

    /// A new image a kernel writes every pixel of; its contents may be anything.
    fn scratch(&mut self, size: [u32; 2]) -> Self::Image {
        self.image(size)
    }

    /// Whether the device holds an image of `size` (both sides above zero).
    fn fits(&self, size: [u32; 2]) -> bool;

    fn counted(&mut self, _event: Counted) {}
}

/// The images a program reads: the padded source frame, then one per `program.layers` and one per
/// `program.sources`, each the size of the source.
pub struct Inputs<'a, I> {
    pub source: &'a I,
    pub layers: Vec<I>,
    pub sources: Vec<I>,
}

/// Which plugin effect a program belongs to. A new `revision` builds its shader again.
#[derive(Clone, Copy, Debug)]
pub struct EffectKey<'a> {
    pub id: &'a str,
    pub revision: u64,
    pub wgsl: &'a str,
}

/// What [`PluginGpu::run`] did.
pub enum Ran<I> {
    /// The frame is recorded. Submit the encoder, call [`LoopFlag::submitted`], and treat the frame
    /// as truncated when [`LoopFlag::clean`] is `false`.
    Done { output: I, flag: LoopFlag },
    /// The program cannot run on this device; the effect renders on the CPU.
    Declined(String),
    /// A loop in the shader ran past the cap on an earlier frame; its GPU kernels stay off until
    /// the WGSL changes.
    Stopped(String),
}

/// Plugin GPU execution on one device: binding layouts, the plugin and host shader caches, loop
/// guards and the draw store.
pub struct PluginGpu {
    device: wgpu::Device,
    queue: wgpu::Queue,
    kernels: wgpu::BindGroupLayout,
    host_layout: wgpu::PipelineLayout,
    flag_layout: wgpu::BindGroupLayout,
    guarded_layout: wgpu::PipelineLayout,
    draws: draw::Store,
    dummy_texture: wgpu::TextureView,
    dummy_buffer: wgpu::Buffer,
    shaders: Mutex<shaders::Shaders>,
    stopped: guard::Stopped,
}

impl PluginGpu {
    /// The executor for `device`. `Err` when the device rejects the binding layouts.
    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue) -> Result<PluginGpu, String> {
        prelude::init_resource(device, "plugin executor", || PluginGpu::build(device, queue))
    }

    fn build(device: &wgpu::Device, queue: &wgpu::Queue) -> PluginGpu {
        let texture = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: false },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let buffer = |binding, ty| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty: wgpu::BindingType::Buffer { ty, has_dynamic_offset: false, min_binding_size: None },
            count: None,
        };
        let kernels = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("plugin kernels"),
            entries: &[
                buffer(0, wgpu::BufferBindingType::Uniform),
                texture(1),
                texture(2),
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::StorageTexture {
                        access: wgpu::StorageTextureAccess::WriteOnly,
                        format: FORMAT,
                        view_dimension: wgpu::TextureViewDimension::D2,
                    },
                    count: None,
                },
                buffer(4, wgpu::BufferBindingType::Storage { read_only: true }),
            ],
        });
        let host_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("host kernels"),
            bind_group_layouts: &[Some(&kernels)],
            immediate_size: 0,
        });
        let (flag_layout, guarded_layout) = guard::layouts(device, &kernels);
        let draws = draw::Store::new(device, &flag_layout);
        let dummy = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("plugin dummy"),
            size: wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: FORMAT,
            usage: wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let dummy_buffer = prelude::buffer_init(device, queue, Some("plugin dummy"), &[0u8; 16], wgpu::BufferUsages::STORAGE);
        PluginGpu {
            device: device.clone(),
            queue: queue.clone(),
            kernels,
            host_layout,
            flag_layout,
            guarded_layout,
            draws,
            dummy_texture: dummy.create_view(&Default::default()),
            dummy_buffer,
            shaders: Mutex::default(),
            stopped: guard::Stopped::default(),
        }
    }

    /// Records `program` for `effect` on `inputs` into `rec`'s encoder.
    pub fn run<R: Recorder>(&self, rec: &mut R, effect: EffectKey<'_>, program: &GpuProgram, inputs: Inputs<'_, R::Image>) -> Ran<R::Image> {
        let guard = self.guard(effect, &mut |event| rec.counted(event));
        if let Some(Err(why)) = guard.as_ref().ok().map(|guard| guard.check()) {
            self.declined(effect.id, &why);
            return Ran::Stopped(why);
        }
        match guard.and_then(|guard| self.record(rec, effect, program, inputs, &guard)) {
            Ok((output, flag)) => Ran::Done { output, flag },
            Err(why) => {
                self.declined(effect.id, &why);
                Ran::Declined(why)
            }
        }
    }

    /// Builds every shader and pipeline `program` needs, so its first frame builds none.
    pub fn warm(&self, effect: EffectKey<'_>, program: &GpuProgram, counted: &mut dyn FnMut(Counted)) -> Result<(), String> {
        self.compute_pipelines(effect, program, counted)?;
        draw::Stage::new(effect, program, None).pipelines(self, counted)
    }

    /// Why the effect's programs were declined, each reason once.
    pub fn reports(&self, effect: &str) -> Vec<String> {
        self.shader_reports(effect)
    }

    /// Forgets the shaders and uploads of every effect `keep` turns down, given its id and revision.
    pub fn retain(&self, keep: impl Fn(&str, u64) -> bool) {
        self.retain_shaders(keep);
    }
}
