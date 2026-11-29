/// The shared bindings and helpers that kernels are compiled after: the uniform parameter block, the
/// `src`, `aux` and `data` bindings, and the math and texel helpers. Apps compile their own kernels after it too.
pub const COMMON_WGSL: &str = include_str!("shaders/common.wgsl");

/// The WGSL every plugin shader is compiled after: [`COMMON_WGSL`], then the plugin kernel API
/// (`out`, `pass_f`, `texel`, `store`, ...). A plugin's WGSL must not redeclare them.
pub const PRELUDE: [&str; 2] = [COMMON_WGSL, include_str!("shaders/plugin.wgsl")];

pub(crate) const HOST_KERNELS: &str = include_str!("shaders/plugin_kernels.wgsl");

/// Pixel format of every image a plugin pass reads or writes: premultiplied RGBA, 32-bit float.
pub const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba32Float;

pub(crate) fn prelude_lines() -> usize {
    PRELUDE.iter().map(|part| part.lines().count()).sum()
}

pub(crate) fn source_lines(message: &str, prelude: usize) -> String {
    let relabel = |number: &str| match number.parse::<usize>() {
        Ok(line) if line > prelude => Some((line - prelude).to_string()),
        Ok(line) => Some(format!("prelude {line}")),
        Err(_) => None,
    };
    let mut out = String::with_capacity(message.len());
    for (n, line) in message.split('\n').enumerate() {
        if n > 0 {
            out.push('\n');
        }
        let gutter = line.trim_start();
        let digits = gutter.chars().take_while(char::is_ascii_digit).count();
        if digits > 0 && gutter[digits..].trim_start().starts_with('│') {
            let indent = &line[..line.len() - gutter.len()];
            let label = relabel(&gutter[..digits]).unwrap_or_default();
            let rest = &gutter[digits..];
            let width = (indent.len() + digits).max(label.len());
            out.push_str(&format!("{label:>width$}{rest}"));
            continue;
        }
        let mut rest = line;
        while let Some(at) = rest.find("wgsl:") {
            let (before, after) = rest.split_at(at + 5);
            out.push_str(before);
            let digits = after.chars().take_while(char::is_ascii_digit).count();
            match relabel(&after[..digits]) {
                Some(label) => out.push_str(&label),
                None => out.push_str(&after[..digits]),
            }
            rest = &after[digits..];
        }
        out.push_str(rest);
    }
    out
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn init_resource<T>(device: &wgpu::Device, label: &str, create: impl FnOnce() -> T) -> Result<T, String> {
    let oom = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
    let internal = device.push_error_scope(wgpu::ErrorFilter::Internal);
    let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(create));
    let validation_error = pollster::block_on(validation.pop());
    let internal_error = pollster::block_on(internal.pop());
    let oom_error = pollster::block_on(oom.pop());
    if let Some(error) = validation_error.or(internal_error).or(oom_error) {
        return Err(format!("GPU initialization ({label}): {error}"));
    }
    result.map_err(|payload| {
        let reason = payload
            .downcast_ref::<String>()
            .map(String::as_str)
            .or_else(|| payload.downcast_ref::<&str>().copied())
            .unwrap_or("native backend panicked");
        format!("GPU initialization ({label}): {reason}")
    })
}

#[cfg(target_arch = "wasm32")]
pub(crate) fn init_resource<T>(_device: &wgpu::Device, _label: &str, create: impl FnOnce() -> T) -> Result<T, String> {
    Ok(create())
}

pub(crate) fn buffer_init(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    label: Option<&str>,
    contents: &[u8],
    usage: wgpu::BufferUsages,
) -> wgpu::Buffer {
    let align = wgpu::COPY_BUFFER_ALIGNMENT as usize;
    let padded = contents.len().div_ceil(align).saturating_mul(align);
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label,
        size: padded as u64,
        usage: usage | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    if padded > 0 {
        if padded == contents.len() {
            queue.write_buffer(&buffer, 0, contents);
        } else {
            let mut data = contents.to_vec();
            data.resize(padded, 0);
            queue.write_buffer(&buffer, 0, &data);
        }
    }
    buffer
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Params {
    pub u: [[u32; 4]; 4],
    pub f: [[f32; 4]; 24],
}

impl Params {
    pub(crate) fn of(f: &[f32], u: &[u32]) -> Params {
        let mut p = Params::default();
        for (i, value) in f.iter().enumerate() {
            if let Some(lane) = p.f.get_mut(i / 4).and_then(|row| row.get_mut(i % 4)) {
                *lane = *value;
            }
        }
        for (i, value) in u.iter().enumerate() {
            if let Some(lane) = p.u.get_mut(i / 4).and_then(|row| row.get_mut(i % 4)) {
                *lane = *value;
            }
        }
        p
    }

    pub(crate) fn bytes(&self) -> Vec<u8> {
        let mut v = Vec::with_capacity(448);
        for r in &self.u {
            for x in r {
                v.extend_from_slice(&x.to_le_bytes());
            }
        }
        for r in &self.f {
            for x in r {
                v.extend_from_slice(&x.to_le_bytes());
            }
        }
        v
    }
}
