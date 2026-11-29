use std::sync::Arc;

use craft_plugin::{Layout, Plan, PlanData, PlanImage, PlanPass};
use craft_plugin_wgpu::{Counted, EffectKey, FORMAT, GpuProgram, Inputs, PluginGpu, Ran, Recorder};

const SIZE: [u32; 2] = [48, 32];

const FILL: [f32; 3] = [0.25, 0.5, 0.75];

const PROBE: &str = r#"
@compute @workgroup_size(16, 16)
fn probe_invert(@builtin(global_invocation_id) id: vec3<u32>) {
    if (!inside_out(id.xy)) { return; }
    let c = texel(src, vec2<i32>(id.xy));
    store(id.xy, vec4<f32>(c.rgb + (vec3<f32>(c.a) - 2.0 * c.rgb) * pass_f(0u), c.a));
}

@vertex
fn vs_probe_fill(@location(0) corner: vec2<f32>) -> @builtin(position) vec4<f32> {
    return vec4<f32>(corner, 0.5, 1.0);
}

@fragment
fn fs_probe_fill() -> @location(0) vec4<f32> {
    return vec4<f32>(pass_f(0u), pass_f(1u), pass_f(2u), 1.0);
}
"#;

const SPIN: &str = r#"
@compute @workgroup_size(16, 16)
fn spin(@builtin(global_invocation_id) id: vec3<u32>) {
    if (!inside_out(id.xy)) { return; }
    var n = 0.0;
    loop {
        n = n + 1.0;
        if (pass_f(0u) < 0.0) { break; }
    }
    store(id.xy, vec4<f32>(n / 1048576.0));
}
"#;

struct Device {
    device: wgpu::Device,
    queue: wgpu::Queue,
}

fn device() -> Option<Device> {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = match pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default())) {
        Ok(adapter) => adapter,
        Err(why) => {
            println!("skipped: no GPU adapter ({why})");
            return None;
        }
    };
    match pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())) {
        Ok((device, queue)) => Some(Device { device, queue }),
        Err(why) => {
            println!("skipped: no GPU device ({why})");
            None
        }
    }
}

struct Rec {
    device: wgpu::Device,
    encoder: wgpu::CommandEncoder,
    events: Vec<Counted>,
}

impl Rec {
    fn new(device: &wgpu::Device) -> Rec {
        Rec { device: device.clone(), encoder: device.create_command_encoder(&Default::default()), events: Vec::new() }
    }

    fn builds(&self) -> usize {
        self.events.iter().filter(|event| matches!(event, Counted::ShaderModule | Counted::ComputePipeline | Counted::RenderPipeline)).count()
    }
}

fn image(device: &wgpu::Device, [width, height]: [u32; 2]) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: FORMAT,
        usage: wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::STORAGE_BINDING
            | wgpu::TextureUsages::COPY_SRC
            | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    })
}

impl Recorder for Rec {
    type Image = wgpu::Texture;

    fn texture(image: &wgpu::Texture) -> &wgpu::Texture {
        image
    }

    fn encoder(&mut self) -> &mut wgpu::CommandEncoder {
        &mut self.encoder
    }

    fn image(&mut self, size: [u32; 2]) -> wgpu::Texture {
        image(&self.device, size)
    }

    fn fits(&self, [w, h]: [u32; 2]) -> bool {
        let most = self.device.limits().max_texture_dimension_2d;
        w > 0 && h > 0 && w <= most && h <= most
    }

    fn counted(&mut self, event: Counted) {
        self.events.push(event);
    }
}

fn source(gpu: &Device) -> (wgpu::Texture, Vec<[f32; 4]>) {
    let [w, h] = SIZE;
    let pixels: Vec<[f32; 4]> = (0..w * h)
        .map(|at| {
            let (x, y) = ((at % w) as f32 / w as f32, (at / w) as f32 / h as f32);
            [x * 0.8, y * 0.6, 0.3, 0.9]
        })
        .collect();
    let texture = image(&gpu.device, SIZE);
    let bytes: Vec<u8> = pixels.iter().flatten().flat_map(|v| v.to_le_bytes()).collect();
    gpu.queue.write_texture(
        wgpu::TexelCopyTextureInfo { texture: &texture, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
        &bytes,
        wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(w * 16), rows_per_image: Some(h) },
        wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
    );
    (texture, pixels)
}

fn read(gpu: &Device, mut rec: Rec, texture: &wgpu::Texture) -> Vec<[f32; 4]> {
    let [w, h] = [texture.width(), texture.height()];
    let row = (w * 16).div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT) * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
    let staging = gpu.device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: u64::from(row * h),
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    rec.encoder.copy_texture_to_buffer(
        texture.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &staging,
            layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: Some(h) },
        },
        wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
    );
    gpu.queue.submit([rec.encoder.finish()]);
    staging.slice(..).map_async(wgpu::MapMode::Read, |mapped| mapped.expect("the readback maps"));
    gpu.device.poll(wgpu::PollType::wait_indefinitely()).expect("the device finishes");
    let view = staging.slice(..).get_mapped_range().expect("the readback is mapped");
    (0..h)
        .flat_map(|y| {
            let line = &view[(y * row) as usize..(y * row + w * 16) as usize];
            line.chunks_exact(16)
                .map(|px| std::array::from_fn(|c| f32::from_le_bytes(px[c * 4..c * 4 + 4].try_into().expect("four bytes"))))
                .collect::<Vec<_>>()
        })
        .collect()
}

fn program(plan: Plan) -> GpuProgram {
    GpuProgram::from_layout(Layout::pointwise().gpu(plan), SIZE, false, |_| None).expect("the plan lowers").expect("the layout has a GPU plan")
}

fn fill_plan() -> Plan {
    let mut plan = Plan::new();
    let corners = plan.buffer(PlanData::Floats(vec![-1.0, -1.0, 3.0, -1.0, -1.0, 3.0]));
    let triangle = plan.buffer(PlanData::Indices(vec![0, 1, 2]));
    plan.pass(PlanPass::draw("probe_fill", PlanImage::Output).vertices(corners, &[2]).indices(triangle).floats(&FILL).clear())
}

fn every_kind_plan() -> Plan {
    let mut plan = fill_plan();
    let (a, b) = (plan.scratch(SIZE), plan.scratch(SIZE));
    let identity = [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [0.0, 0.0, 0.0, 1.0]];
    let draw = plan.passes.remove(0);
    plan.pass(PlanPass::matrix(PlanImage::Source, a, identity)).pass(PlanPass::new("probe_invert", a, b).floats(&[1.0])).pass(draw)
}

fn run(gpu: &Device, executor: &PluginGpu, effect: EffectKey<'_>, program: &GpuProgram, input: &wgpu::Texture) -> (Rec, Ran<wgpu::Texture>) {
    let mut rec = Rec::new(&gpu.device);
    let ran = executor.run(&mut rec, effect, program, Inputs { source: input, layers: Vec::new(), sources: Vec::new() });
    (rec, ran)
}

fn done(ran: Ran<wgpu::Texture>) -> wgpu::Texture {
    match ran {
        Ran::Done { output, .. } => output,
        Ran::Declined(why) | Ran::Stopped(why) => panic!("the program runs: {why}"),
    }
}

fn worst(gpu: &[[f32; 4]], cpu: &[[f32; 4]]) -> f32 {
    assert_eq!(gpu.len(), cpu.len());
    gpu.iter().zip(cpu).flat_map(|(a, b)| a.iter().zip(b).map(|(a, b)| (a - b).abs())).fold(0.0, f32::max)
}

#[test]
fn draw_pass_matches_cpu_within_1_255() {
    let Some(gpu) = device() else { return };
    let executor = PluginGpu::new(&gpu.device, &gpu.queue).expect("the executor builds");
    let (input, _) = source(&gpu);
    let effect = EffectKey { id: "test.draw", revision: 1, wgsl: PROBE };
    let (rec, ran) = run(&gpu, &executor, effect, &program(fill_plan()), &input);
    let output = done(ran);
    let pixels = read(&gpu, rec, &output);
    let cpu = vec![[FILL[0], FILL[1], FILL[2], 1.0]; pixels.len()];
    assert!(worst(&pixels, &cpu) <= 1.0 / 255.0, "the draw pass fills like the probe's CPU render");
}

#[test]
fn a_plugin_kernel_after_a_host_kernel_matches_cpu() {
    let Some(gpu) = device() else { return };
    let executor = PluginGpu::new(&gpu.device, &gpu.queue).expect("the executor builds");
    let (input, pixels) = source(&gpu);
    let mut plan = Plan::new();
    let a = plan.scratch(SIZE);
    let identity = [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [0.0, 0.0, 0.0, 1.0]];
    let plan = plan.pass(PlanPass::matrix(PlanImage::Source, a, identity)).pass(PlanPass::new("probe_invert", a, PlanImage::Output).floats(&[1.0]));
    let effect = EffectKey { id: "test.invert", revision: 1, wgsl: PROBE };
    let (rec, ran) = run(&gpu, &executor, effect, &program(plan), &input);
    let output = done(ran);
    let got = read(&gpu, rec, &output);
    let cpu: Vec<[f32; 4]> = pixels.iter().map(|&[r, g, b, a]| [a - r, a - g, a - b, a]).collect();
    assert!(worst(&got, &cpu) <= 1.0 / 255.0, "inverting through a host matrix matches the CPU");
}

#[test]
fn warm_builds_no_shader_on_second_frame() {
    let Some(gpu) = device() else { return };
    let executor = PluginGpu::new(&gpu.device, &gpu.queue).expect("the executor builds");
    let (input, _) = source(&gpu);
    let program = program(every_kind_plan());
    assert!(program.passes.iter().any(|pass| pass.host.is_some()) && program.passes.iter().any(|pass| pass.draw.is_some()));
    let effect = EffectKey { id: "test.warm", revision: 1, wgsl: PROBE };
    let mut warmed = Vec::new();
    executor.warm(effect, &program, &mut |event| warmed.push(event)).expect("warming builds everything");
    assert!(warmed.contains(&Counted::ShaderModule), "warming builds the shaders");
    for frame in 0..2 {
        let (rec, ran) = run(&gpu, &executor, effect, &program, &input);
        assert_eq!(rec.builds(), 0, "frame {frame} builds no shader or pipeline");
        assert!(rec.events.contains(&Counted::Draw) && rec.events.contains(&Counted::Dispatch));
        done(ran);
    }
}

#[test]
fn loop_cap_declines() {
    let Some(gpu) = device() else { return };
    let executor = PluginGpu::new(&gpu.device, &gpu.queue).expect("the executor builds");
    let (input, _) = source(&gpu);
    let program = program(Plan::new().pass(PlanPass::new("spin", PlanImage::Source, PlanImage::Output)));
    let effect = EffectKey { id: "test.spin", revision: 1, wgsl: SPIN };
    let (rec, ran) = run(&gpu, &executor, effect, &program, &input);
    let Ran::Done { flag, .. } = ran else { panic!("the first frame records") };
    gpu.queue.submit([rec.encoder.finish()]);
    flag.submitted();
    gpu.device.poll(wgpu::PollType::wait_indefinitely()).expect("the device finishes");
    assert!(!flag.clean(), "the endless loop raised its flag");
    let (_, ran) = run(&gpu, &executor, effect, &program, &input);
    let Ran::Stopped(why) = ran else { panic!("the next frame is turned away before it records") };
    assert!(executor.reports(effect.id).contains(&why), "the reason is reported");
    let invert = EffectKey { id: "test.after-spin", revision: 1, wgsl: PROBE };
    let one = Plan::new().pass(PlanPass::new("probe_invert", PlanImage::Source, PlanImage::Output));
    let (_, ran) = run(&gpu, &executor, invert, &self::program(one), &input);
    assert!(matches!(ran, Ran::Done { .. }), "another shader still runs");
}

#[test]
fn two_plugin_gpus_keep_their_own_stopped_shaders() {
    let Some(gpu) = device() else { return };
    let stopping = PluginGpu::new(&gpu.device, &gpu.queue).expect("the executor builds");
    let other = PluginGpu::new(&gpu.device, &gpu.queue).expect("the executor builds");
    let (input, _) = source(&gpu);
    let program = program(Plan::new().pass(PlanPass::new("spin", PlanImage::Source, PlanImage::Output)));
    let effect = EffectKey { id: "test.spin", revision: 1, wgsl: SPIN };
    let (rec, ran) = run(&gpu, &stopping, effect, &program, &input);
    let Ran::Done { flag, .. } = ran else { panic!("the first frame records") };
    gpu.queue.submit([rec.encoder.finish()]);
    flag.submitted();
    gpu.device.poll(wgpu::PollType::wait_indefinitely()).expect("the device finishes");
    assert!(!flag.clean(), "the endless loop raised its flag");
    let (_, ran) = run(&gpu, &stopping, effect, &program, &input);
    assert!(matches!(ran, Ran::Stopped(_)), "the executor that saw the loop turns the shader away");
    let (_, ran) = run(&gpu, &other, effect, &program, &input);
    assert!(matches!(ran, Ran::Done { .. }), "another executor still runs it");
}

#[test]
fn compile_errors_quote_lines_of_the_plugin_source() {
    let Some(gpu) = device() else { return };
    let executor = PluginGpu::new(&gpu.device, &gpu.queue).expect("the executor builds");
    let (input, _) = source(&gpu);
    let wgsl = "fn helper() -> f32 {\n    return 1.0;\n}\n@compute @workgroup_size(16, 16) fn tint(@builtin(global_invocation_id) id: vec3<u32>) { let x = ; }\n";
    let program = program(Plan::new().pass(PlanPass::new("tint", PlanImage::Source, PlanImage::Output)));
    let (_, ran) = run(&gpu, &executor, EffectKey { id: "test.lines", revision: 1, wgsl }, &program, &input);
    let Ran::Declined(report) = ran else { panic!("a shader that does not compile is declined") };
    assert!(report.contains("wgsl:4:"), "the error points at line 4 of the plugin's source: {report}");
    assert!(report.lines().any(|line| line.trim_start().starts_with("4 │")), "the quoted line is numbered 4: {report}");
}

#[test]
fn a_cached_texture_is_kept_across_frames() {
    let Some(gpu) = device() else { return };
    let executor = PluginGpu::new(&gpu.device, &gpu.queue).expect("the executor builds");
    let (input, _) = source(&gpu);
    let bytes: Arc<[u8]> = [0.5f32, 0.25, 0.125, 1.0].repeat(4).iter().flat_map(|v| v.to_le_bytes()).collect();
    let mut plan = Plan::new();
    let picture = plan.texture("pattern", [2, 2]);
    let plan = plan.pass(PlanPass::new("probe_invert", picture, PlanImage::Output));
    let program = GpuProgram::from_layout(Layout::pointwise().gpu(plan), SIZE, false, |_| Some(bytes.clone())).expect("lowers").expect("gpu");
    let effect = EffectKey { id: "test.texture", revision: 1, wgsl: PROBE };
    let uploads = |rec: &Rec| rec.events.iter().filter(|event| matches!(event, Counted::Upload(_))).count();
    let (first, ran) = run(&gpu, &executor, effect, &program, &input);
    done(ran);
    let (second, ran) = run(&gpu, &executor, effect, &program, &input);
    done(ran);
    assert!(uploads(&first) > uploads(&second), "the second frame reuses the upload");
}
