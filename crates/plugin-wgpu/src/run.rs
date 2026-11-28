use craft_plugin_host::kernels::{GpuProgram, GpuSlot};

use crate::draw::{Stage, Target, check_data, check_draw};
use crate::guard::ShaderGuard;
use crate::prelude::{Params, buffer_init};
use crate::shaders::Count;
use crate::{Counted, EffectKey, Inputs, LoopFlag, PluginGpu, Recorder};

const SOURCE: usize = 0;
const OUTPUT: usize = 1;

#[derive(Clone)]
pub(crate) enum Held<I> {
    App(I),
    Own(wgpu::Texture),
}

type Slot<I> = ([u32; 2], Option<Held<I>>);

pub(crate) fn texture_of<R: Recorder>(held: &Held<R::Image>) -> &wgpu::Texture {
    match held {
        Held::App(image) => R::texture(image),
        Held::Own(texture) => texture,
    }
}

pub(crate) struct Dispatch<'a> {
    pub pipeline: &'a wgpu::ComputePipeline,
    pub label: &'a str,
    pub guard: Option<&'a wgpu::BindGroup>,
    pub params: &'a Params,
    pub src: &'a wgpu::Texture,
    pub aux: Option<&'a wgpu::Texture>,
    pub out: &'a wgpu::Texture,
    pub data: Option<&'a wgpu::Buffer>,
}

impl PluginGpu {
    pub(crate) fn record<R: Recorder>(
        &self,
        rec: &mut R,
        effect: EffectKey<'_>,
        program: &GpuProgram,
        inputs: Inputs<'_, R::Image>,
        guard: &ShaderGuard,
    ) -> Result<(R::Image, LoopFlag), String> {
        let source = R::texture(inputs.source);
        let frame = [source.width(), source.height()];
        check(program, frame, |w, h| rec.fits([w, h]))?;
        if inputs.layers.len() != program.layers.len() || inputs.sources.len() != program.sources.len() {
            return Err(format!(
                "the plan reads {} layers and {} source frames, and the app gave {} and {}",
                program.layers.len(),
                program.sources.len(),
                inputs.layers.len(),
                inputs.sources.len()
            ));
        }
        let pipelines = self.compute_pipelines(effect, program, &mut |event| rec.counted(event))?;
        let mut stage = Stage::new(effect, program, Some(guard.bind.clone()));
        stage.prepare(self, &mut |event| rec.counted(event))?;
        let sizes: Vec<[u32; 2]> = [frame, frame]
            .into_iter()
            .chain(program.images.iter().copied())
            .chain(program.textures.iter().map(|texture| texture.size))
            .chain(program.layers.iter().map(|_| frame))
            .chain(program.sources.iter().map(|_| frame))
            .collect();
        let missing = || "the plan names an image or a kernel it does not have".to_string();
        let mut images: Vec<Option<Held<R::Image>>> = vec![None; sizes.len()];
        *images.get_mut(SOURCE).ok_or_else(missing)? = Some(Held::App(inputs.source.clone()));
        for texture in 0..program.textures.len() {
            let at = index(GpuSlot::Texture(texture), program).ok_or_else(missing)?;
            *images.get_mut(at).ok_or_else(missing)? = Some(Held::Own(stage.texture(self, texture, &mut |event| rec.counted(event))?));
        }
        for (layer, image) in inputs.layers.into_iter().enumerate() {
            *images.get_mut(index(GpuSlot::Layer(layer), program).ok_or_else(missing)?).ok_or_else(missing)? = Some(Held::App(image));
        }
        for (at, image) in inputs.sources.into_iter().enumerate() {
            *images.get_mut(index(GpuSlot::SourceAt(at), program).ok_or_else(missing)?).ok_or_else(missing)? = Some(Held::App(image));
        }
        let mut slots: Vec<Slot<R::Image>> = sizes.into_iter().zip(images).collect();
        self.passes(rec, program, &pipelines, guard, &mut stage, &mut slots)?;
        let flag = guard.copy(&self.device, rec.encoder());
        rec.counted(Counted::LoopFlagRead);
        match slots.get_mut(OUTPUT).and_then(|(_, held)| held.take()) {
            Some(Held::App(output)) => Ok((output, flag)),
            Some(Held::Own(_)) | None => Err("the plan never wrote its output".to_string()),
        }
    }

    fn passes<R: Recorder>(
        &self,
        rec: &mut R,
        program: &GpuProgram,
        pipelines: &[wgpu::ComputePipeline],
        guard: &ShaderGuard,
        stage: &mut Stage,
        slots: &mut [Slot<R::Image>],
    ) -> Result<(), String> {
        let missing = || "the plan names an image or a kernel it does not have".to_string();
        let mut compute = pipelines.iter();
        for (n, pass) in program.passes.iter().enumerate() {
            rec.counted(Counted::PluginPass);
            let read = |slot: GpuSlot| index(slot, program).and_then(|at| slots.get(at)?.1.clone()).ok_or_else(missing);
            let src = read(pass.src)?;
            let aux = pass.aux.map(read).transpose()?;
            let target = index(pass.out, program).ok_or_else(missing)?;
            let size = slots.get(target).ok_or_else(missing)?.0;
            let out = match &pass.draw {
                None => {
                    let pipeline = compute.next().ok_or_else(missing)?;
                    let out = rec.image(size);
                    let data = (!pass.data.is_empty()).then(|| self.data(&pass.data, &mut |event| rec.counted(event)));
                    let dispatch = Dispatch {
                        pipeline,
                        label: &pass.kernel,
                        guard: pass.host.is_none().then_some(&guard.bind),
                        params: &Params::of(&pass.f, &pass.u),
                        src: texture_of::<R>(&src),
                        aux: aux.as_ref().map(texture_of::<R>),
                        out: R::texture(&out),
                        data: data.as_ref(),
                    };
                    self.dispatch(rec, dispatch);
                    Some(Held::App(out))
                }
                Some(_) => {
                    let stays_open =
                        program.passes.get(n + 1).is_some_and(|next| next.out == pass.out && next.draw.as_ref().is_some_and(|draw| !draw.clear));
                    let below = slots.get(target).and_then(|(_, held)| held.clone());
                    stage.draw(self, rec, pass, &src, aux.as_ref(), Target { index: target, size, below: below.as_ref(), stays_open })?
                }
            };
            if let Some(out) = out {
                slots.get_mut(target).ok_or_else(missing)?.1 = Some(out);
            }
        }
        Ok(())
    }

    pub(crate) fn compute_pipelines(
        &self,
        effect: EffectKey<'_>,
        program: &GpuProgram,
        count: Count<'_>,
    ) -> Result<Vec<wgpu::ComputePipeline>, String> {
        let compute = || program.passes.iter().filter(|pass| pass.draw.is_none());
        let plain: Vec<&str> = compute().filter(|pass| pass.host.is_none()).map(|pass| pass.kernel.as_str()).collect();
        let mut plain = self.plugin_pipelines(effect, &plain, count)?.into_iter();
        compute()
            .map(|pass| match &pass.host {
                Some(source) => self.host_pipeline(source, &pass.kernel, count),
                None => plain.next().ok_or_else(|| "a plugin kernel was not built".to_string()),
            })
            .collect()
    }

    fn data(&self, values: &[f32], count: Count<'_>) -> wgpu::Buffer {
        let mut bytes: Vec<u8> = values.iter().flat_map(|value| value.to_le_bytes()).collect();
        bytes.resize(bytes.len().max(16), 0);
        count(Counted::Buffer(bytes.len()));
        buffer_init(&self.device, &self.queue, Some("data"), &bytes, wgpu::BufferUsages::STORAGE)
    }

    pub(crate) fn dispatch<R: Recorder>(&self, rec: &mut R, dispatch: Dispatch<'_>) {
        let Dispatch { pipeline, label, guard, params, src, aux, out, data } = dispatch;
        let bytes = params.bytes();
        rec.counted(Counted::Uniform(bytes.len()));
        let uniform = buffer_init(&self.device, &self.queue, None, &bytes, wgpu::BufferUsages::UNIFORM);
        let src = src.create_view(&Default::default());
        let aux = aux.map(|aux| aux.create_view(&Default::default()));
        let out_view = out.create_view(&Default::default());
        let bound = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &self.kernels,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: uniform.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&src) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(aux.as_ref().unwrap_or(&self.dummy_texture)) },
                wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(&out_view) },
                wgpu::BindGroupEntry { binding: 4, resource: data.unwrap_or(&self.dummy_buffer).as_entire_binding() },
            ],
        });
        {
            let mut pass = rec.encoder().begin_compute_pass(&wgpu::ComputePassDescriptor { label: Some(label), timestamp_writes: None });
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &bound, &[]);
            if let Some(guard) = guard {
                pass.set_bind_group(1, guard, &[]);
            }
            pass.dispatch_workgroups(out.width().div_ceil(16).max(1), out.height().div_ceil(16).max(1), 1);
        }
        rec.counted(Counted::Dispatch);
    }
}

fn index(slot: GpuSlot, program: &GpuProgram) -> Option<usize> {
    let scratch = program.images.len();
    match slot {
        GpuSlot::Source => Some(SOURCE),
        GpuSlot::Output => Some(OUTPUT),
        GpuSlot::Scratch(i) if i < scratch => Some(2 + i),
        GpuSlot::Texture(i) if i < program.textures.len() => Some(2 + scratch + i),
        GpuSlot::Layer(i) if i < program.layers.len() => Some(2 + scratch + program.textures.len() + i),
        GpuSlot::SourceAt(i) if i < program.sources.len() => Some(2 + scratch + program.textures.len() + program.layers.len() + i),
        GpuSlot::Scratch(_) | GpuSlot::Texture(_) | GpuSlot::Layer(_) | GpuSlot::SourceAt(_) => None,
    }
}

fn check(program: &GpuProgram, frame: [u32; 2], fits: impl Fn(u32, u32) -> bool) -> Result<(), String> {
    if let Some((i, &[w, h])) = std::iter::once(&frame).chain(&program.images).enumerate().find(|&(_, &[w, h])| !fits(w, h)) {
        return Err(format!("image {i} of the plan is {w}x{h}, larger than this GPU holds"));
    }
    check_data(program, &fits)?;
    let mut written: Vec<usize> = std::iter::once(SOURCE)
        .chain(2 + program.images.len()..2 + program.images.len() + program.textures.len() + program.layers.len() + program.sources.len())
        .collect();
    for (n, pass) in program.passes.iter().enumerate() {
        let read_before_written = |slot: GpuSlot| index(slot, program).is_none_or(|at| !written.contains(&at));
        if read_before_written(pass.src) || pass.aux.is_some_and(read_before_written) {
            return Err(format!("pass {n} reads an image the plan does not have or has not written yet"));
        }
        written.push(index(pass.out, program).ok_or_else(|| format!("pass {n} writes an image the plan does not have"))?);
        if let Some(draw) = &pass.draw {
            check_draw(n, draw, program, true)?;
        }
    }
    Ok(())
}
