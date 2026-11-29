use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, MutexGuard};

use crate::draw::DrawKey;
use crate::guard::{ShaderGuard, cap_loops, digest};
use crate::prelude::{HOST_KERNELS, PRELUDE, init_resource, prelude_lines, source_lines};
use crate::{Counted, EffectKey, PluginGpu};

const MAX_HOST_MODULES: usize = 64;
const MAX_PLUGIN_KERNELS: usize = 256;
const MAX_PLUGIN_REPORTS: usize = 16;

pub(crate) type Count<'a> = &'a mut dyn FnMut(Counted);

pub(crate) struct Shader {
    revision: u64,
    module: Result<wgpu::ShaderModule, String>,
    pipelines: HashMap<String, Result<wgpu::ComputePipeline, String>>,
    draws: HashMap<DrawKey, Result<wgpu::RenderPipeline, String>>,
    reported: BTreeSet<String>,
    guard: Option<Arc<ShaderGuard>>,
}

struct HostModule {
    module: Result<wgpu::ShaderModule, String>,
    pipelines: HashMap<String, Result<wgpu::ComputePipeline, String>>,
    used: u64,
}

#[derive(Default)]
pub(crate) struct Shaders {
    shaders: HashMap<String, Shader>,
    host: HashMap<String, HostModule>,
    host_clock: u64,
}

pub(crate) fn build_pipeline(
    device: &wgpu::Device,
    count: Count<'_>,
    module: &wgpu::ShaderModule,
    layout: &wgpu::PipelineLayout,
    entry: &str,
) -> Result<wgpu::ComputePipeline, String> {
    init_resource(device, entry, || {
        count(Counted::ComputePipeline);
        device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some(entry),
            layout: Some(layout),
            module,
            entry_point: Some(entry),
            compilation_options: Default::default(),
            cache: None,
        })
    })
}

impl PluginGpu {
    fn lock_shaders(&self) -> Result<MutexGuard<'_, Shaders>, String> {
        self.shaders.lock().map_err(|_| "the plugin shader cache is poisoned".to_string())
    }

    fn shader<T>(
        &self,
        effect: EffectKey<'_>,
        count: Count<'_>,
        with: impl FnOnce(&mut Shader, &wgpu::ShaderModule, Count<'_>) -> Result<T, String>,
    ) -> Result<T, String> {
        let mut plugins = self.lock_shaders()?;
        let compile = |count: &mut dyn FnMut(Counted)| {
            let source: String = PRELUDE.iter().copied().chain([effect.wgsl]).collect();
            let device = &self.device;
            let mut build = |source| {
                init_resource(device, effect.id, || {
                    count(Counted::ShaderModule);
                    device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some(effect.id), source })
                })
            };
            let module = match cap_loops(&source) {
                Ok(capped) => build(wgpu::ShaderSource::Naga(std::borrow::Cow::Owned(capped)))
                    .map_err(|why| build(wgpu::ShaderSource::Wgsl(source.as_str().into())).err().unwrap_or(why)),
                Err(_) => build(wgpu::ShaderSource::Wgsl(source.as_str().into())),
            }
            .map_err(|why| source_lines(&why, prelude_lines()));
            let guard = module.is_ok().then(|| Arc::new(ShaderGuard::new(device, &self.flag_layout, digest(effect.wgsl), self.stopped.clone())));
            Shader { revision: effect.revision, module, pipelines: HashMap::new(), draws: HashMap::new(), reported: BTreeSet::new(), guard }
        };
        let shader = match plugins.shaders.entry(effect.id.to_string()) {
            std::collections::hash_map::Entry::Occupied(kept) => {
                let shader = kept.into_mut();
                if shader.revision != effect.revision {
                    *shader = compile(&mut *count);
                }
                shader
            }
            std::collections::hash_map::Entry::Vacant(free) => free.insert(compile(&mut *count)),
        };
        let module = shader.module.clone()?;
        with(shader, &module, count)
    }

    pub(crate) fn plugin_pipelines(&self, effect: EffectKey<'_>, kernels: &[&str], count: Count<'_>) -> Result<Vec<wgpu::ComputePipeline>, String> {
        self.shader(effect, count, |shader, module, count| {
            let mut built = Vec::with_capacity(kernels.len());
            for kernel in kernels {
                if !shader.pipelines.contains_key(*kernel) && shader.pipelines.len() >= MAX_PLUGIN_KERNELS {
                    return Err(format!("more than {MAX_PLUGIN_KERNELS} kernel names"));
                }
                let pipeline = shader
                    .pipelines
                    .entry(kernel.to_string())
                    .or_insert_with(|| build_pipeline(&self.device, &mut *count, module, &self.guarded_layout, kernel))
                    .clone()?;
                built.push(pipeline);
            }
            Ok(built)
        })
    }

    pub(crate) fn guard(&self, effect: EffectKey<'_>, count: Count<'_>) -> Result<Arc<ShaderGuard>, String> {
        self.shader(effect, count, |shader, _, _| shader.guard.clone().ok_or_else(|| "the shader has no loop guard".to_string()))
    }

    pub(crate) fn host_pipeline(&self, wgsl: &str, entry: &str, count: Count<'_>) -> Result<wgpu::ComputePipeline, String> {
        let mut plugins = self.lock_shaders()?;
        plugins.host_clock += 1;
        let clock = plugins.host_clock;
        if !plugins.host.contains_key(wgsl) {
            if plugins.host.len() >= MAX_HOST_MODULES
                && let Some(oldest) = plugins.host.iter().min_by_key(|(_, kept)| kept.used).map(|(key, _)| key.clone())
            {
                plugins.host.remove(&oldest);
            }
            let source: String = PRELUDE.iter().copied().chain([HOST_KERNELS, wgsl]).collect();
            let module = init_resource(&self.device, "host kernels", || {
                count(Counted::ShaderModule);
                self.device.create_shader_module(wgpu::ShaderModuleDescriptor {
                    label: Some("host kernels"),
                    source: wgpu::ShaderSource::Wgsl(source.into()),
                })
            });
            plugins.host.insert(wgsl.to_string(), HostModule { module, pipelines: HashMap::new(), used: clock });
        }
        let host = plugins.host.get_mut(wgsl).ok_or("the host kernel module was not kept")?;
        host.used = clock;
        let module = host.module.clone()?;
        if let Some(built) = host.pipelines.get(entry) {
            return built.clone();
        }
        let built = build_pipeline(&self.device, count, &module, &self.host_layout, entry);
        host.pipelines.insert(entry.to_string(), built.clone());
        built
    }

    pub(crate) fn draw_pipeline(&self, effect: EffectKey<'_>, key: &DrawKey, count: Count<'_>) -> Result<wgpu::RenderPipeline, String> {
        self.shader(effect, count, |shader, module, count| {
            if !shader.draws.contains_key(key) && shader.draws.len() >= MAX_PLUGIN_KERNELS {
                return Err(format!("more than {MAX_PLUGIN_KERNELS} kinds of draw pass"));
            }
            let build = || {
                init_resource(&self.device, &key.kernel, || {
                    count(Counted::RenderPipeline);
                    crate::draw::pipeline(&self.device, self.draws.pipeline_layout(), module, key)
                })
            };
            shader.draws.entry(key.clone()).or_insert_with(build).clone()
        })
    }

    pub(crate) fn declined(&self, effect: &str, why: &str) {
        let Ok(mut plugins) = self.lock_shaders() else { return };
        let Some(shader) = plugins.shaders.get_mut(effect) else { return };
        if shader.reported.len() < MAX_PLUGIN_REPORTS && shader.reported.insert(why.to_string()) {
            log::warn!("plugin effect {effect} renders on the CPU: {why}");
        }
    }

    pub(crate) fn shader_reports(&self, effect: &str) -> Vec<String> {
        self.lock_shaders().ok().and_then(|plugins| Some(plugins.shaders.get(effect)?.reported.iter().cloned().collect())).unwrap_or_default()
    }

    pub(crate) fn retain_shaders(&self, keep: impl Fn(&str, u64) -> bool) {
        let Ok(mut plugins) = self.lock_shaders() else { return };
        plugins.shaders.retain(|effect, shader| keep(effect, shader.revision));
        self.draws.retain(|effect| plugins.shaders.contains_key(effect));
    }
}
