use craft_plugin::{CoreCall, RasterCall};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use craft_plugin::doc_core::{Schema, motion};
use craft_plugin::{
    AppEvent, AudioRequest, Call, Channel, Dropped, EffectSpec, FrameRequest, LayerPlacement, Layout, ListEvent, MaskPath, Overlay, PanelReply,
    ParamKind, ParamsAt, Pixel, PixelAspect, Place, Plan, PlanPass, Pointer, PointerPhase, RasterCx, Rect, Scene, Shutter, TaskStatus, TimeCx,
    ToolEvent, ToolEventKind, Topic, UiEvent, UiEventKind, UiInput, Value, Widget, WorkingSpace,
};
pub use serde_json::json;

mod doc;
pub use doc::{FakeDoc, FakeProp};

use crate::panel::walk;
use crate::{Access, AuxPlanes, Bundle, CoreHost, Limits, Pixels, Plugin, PluginError, Retained, Samples};

pub const MAX_PADDING: u32 = 4096;
const TASK_WAIT: Duration = Duration::from_secs(60);
pub const RENDER_LAYER: u64 = 1;

#[macro_export]
macro_rules! assert_frame {
    ($render:expr, $name:expr) => {
        $crate::testing::assert_frame($name, $render)
    };
}

#[derive(Clone, Debug, PartialEq)]
pub struct Picture {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<Pixel>,
}

impl Picture {
    pub fn new(width: u32, height: u32) -> Picture {
        Picture { width, height, pixels: vec![[0.0; 4]; width as usize * height as usize] }
    }

    pub fn at(&self, x: u32, y: u32) -> Pixel {
        self.pixels[y as usize * self.width as usize + x as usize]
    }

    pub fn open(path: &Path) -> Result<Picture, String> {
        let image = image::open(path).map_err(|e| format!("{}: {e}", path.display()))?.to_rgba8();
        let pixels = image
            .pixels()
            .map(|p| {
                let a = f32::from(p[3]) / 255.0;
                [f32::from(p[0]) / 255.0 * a, f32::from(p[1]) / 255.0 * a, f32::from(p[2]) / 255.0 * a, a]
            })
            .collect();
        Ok(Picture { width: image.width(), height: image.height(), pixels })
    }

    pub fn rgba8(&self) -> Vec<u8> {
        let byte = |v: f32| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
        self.pixels
            .iter()
            .flat_map(|p| {
                let a = p[3].clamp(0.0, 1.0);
                let straight = |c: f32| if a > 0.0 { byte(c / a) } else { 0 };
                [straight(p[0]), straight(p[1]), straight(p[2]), byte(a)]
            })
            .collect()
    }

    pub fn over_black(&self) -> Picture {
        Picture { pixels: self.pixels.iter().map(|p| [p[0], p[1], p[2], 1.0]).collect(), ..*self }
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder).map_err(|e| format!("{}: {e}", folder.display()))?;
        }
        image::save_buffer(path, &self.rgba8(), self.width, self.height, image::ColorType::Rgba8).map_err(|e| format!("{}: {e}", path.display()))
    }

    fn padded(&self, [left, top, right, bottom]: [u32; 4]) -> Picture {
        let mut out = Picture::new(self.width + left + right, self.height + top + bottom);
        let width = self.width as usize;
        for (y, row) in self.pixels.chunks_exact(width.max(1)).enumerate() {
            let at = (y + top as usize) * out.width as usize + left as usize;
            out.pixels[at..at + width].copy_from_slice(row);
        }
        out
    }

    fn pixels(&self) -> Pixels {
        Pixels { width: self.width, height: self.height, data: self.pixels.clone() }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pattern {
    Photo,
    Gradient,
    Checker,
    Shapes,
    Text,
    Empty,
}

impl Pattern {
    pub const NAMES: [&str; 6] = ["photo", "gradient", "checker", "shapes", "text", "empty"];

    pub fn named(name: &str) -> Option<Pattern> {
        let all = [Pattern::Photo, Pattern::Gradient, Pattern::Checker, Pattern::Shapes, Pattern::Text, Pattern::Empty];
        Pattern::NAMES.iter().position(|known| *known == name).map(|at| all[at])
    }

    pub fn picture(self, width: u32, height: u32) -> Picture {
        let (w, h) = (width as f32, height as f32);
        let mut picture = Picture::new(width, height);
        if self == Pattern::Text {
            draw_text(&mut picture);
            return picture;
        }
        for (i, pixel) in picture.pixels.iter_mut().enumerate() {
            let (x, y) = ((i as u32 % width) as f32 + 0.5, (i as u32 / width) as f32 + 0.5);
            *pixel = match self {
                Pattern::Photo => photo(x / w, y / h, w / h),
                Pattern::Gradient => [x / w, y / h, 1.0 - x / w, 1.0],
                Pattern::Checker => {
                    let cell = (h / 8.0).max(1.0);
                    let on = ((x / cell) as u32 + (y / cell) as u32).is_multiple_of(2);
                    if on { [1.0; 4] } else { [0.0, 0.0, 0.0, 1.0] }
                }
                Pattern::Shapes => shapes(x, y, w, h),
                Pattern::Text | Pattern::Empty => [0.0; 4],
            };
        }
        picture
    }
}

fn photo(u: f32, v: f32, aspect: f32) -> Pixel {
    let sky = [0.25 + 0.35 * v, 0.45 + 0.3 * v, 0.95 - 0.25 * v];
    let sun = ((((u - 0.72) * aspect).powi(2) + (v - 0.28).powi(2)).sqrt() < 0.09) as u8 as f32;
    let ridge = 0.62 + 0.06 * (u * 9.0).sin() + 0.03 * (u * 23.0 + 1.0).sin();
    let near = 0.8 + 0.04 * (u * 5.0 + 2.0).cos();
    let rgb = if v > near {
        let shade = 0.55 + 0.25 * ((u * 40.0).sin() * (v * 31.0).cos()).abs();
        [0.18 * shade, 0.42 * shade, 0.12 * shade]
    } else if v > ridge {
        let depth = (v - ridge) / (near - ridge).max(1e-3);
        [0.32 - 0.1 * depth, 0.38 - 0.05 * depth, 0.46 - 0.2 * depth]
    } else {
        std::array::from_fn(|c| sky[c] + sun * ([1.0, 0.92, 0.7][c] - sky[c]))
    };
    [rgb[0], rgb[1], rgb[2], 1.0]
}

fn shapes(x: f32, y: f32, w: f32, h: f32) -> Pixel {
    let disc = ((x - w * 0.3).powi(2) + (y - h * 0.45).powi(2)).sqrt() < h * 0.14;
    let bar = (x - w * 0.62).abs() < w * 0.012 && (y - h * 0.5).abs() < h * 0.3;
    let block = (x - w * 0.8).abs() < w * 0.06 && (y - h * 0.3).abs() < h * 0.08;
    let dim = (x - w * 0.8).abs() < w * 0.06 && (y - h * 0.7).abs() < h * 0.08;
    match (disc, bar, block, dim) {
        (true, ..) => [1.0, 1.0, 1.0, 1.0],
        (_, true, ..) => [0.1, 0.6, 1.0, 1.0],
        (_, _, true, _) => [1.0, 0.35, 0.05, 1.0],
        (_, _, _, true) => [0.25, 0.25, 0.25, 1.0],
        _ => [0.0; 4],
    }
}

fn draw_text(picture: &mut Picture) {
    let (width, height) = (picture.width, picture.height);
    let stroke = (height / 40).max(2) as i64;
    let glyphs: [&[(f32, f32, f32, f32)]; 3] = [
        &[(0.0, 0.0, 0.0, 1.0), (0.0, 0.0, 1.0, 0.0), (0.0, 0.5, 0.8, 0.5)],
        &[(0.0, 0.0, 1.0, 1.0), (1.0, 0.0, 0.0, 1.0)],
        &[(0.0, 0.0, 0.0, 1.0), (0.0, 1.0, 1.0, 1.0), (1.0, 1.0, 1.0, 0.0), (1.0, 0.0, 0.0, 0.0)],
    ];
    let (glyph_w, glyph_h) = (width as f32 * 0.16, height as f32 * 0.4);
    for (n, glyph) in glyphs.iter().enumerate() {
        let (left, top) = (width as f32 * (0.18 + 0.24 * n as f32), height as f32 * 0.3);
        for (x0, y0, x1, y1) in glyph.iter() {
            for step in 0..=400 {
                let t = step as f32 / 400.0;
                let (cx, cy) = (left + (x0 + (x1 - x0) * t) * glyph_w, top + (y0 + (y1 - y0) * t) * glyph_h);
                for dy in -stroke..=stroke {
                    for dx in -stroke..=stroke {
                        let (x, y) = (cx as i64 + dx, cy as i64 + dy);
                        if x >= 0 && y >= 0 && (x as u32) < width && (y as u32) < height {
                            picture.pixels[(y as u32 * width + x as u32) as usize] = [1.0; 4];
                        }
                    }
                }
            }
        }
    }
}

pub fn pointer(kind: ToolEventKind, comp: [f64; 2]) -> ToolEvent {
    ToolEvent {
        kind,
        comp,
        layer: Some(comp),
        layer_id: None,
        modifiers: Default::default(),
        pressure: 1.0,
        scroll: [0.0; 2],
        key: String::new(),
        zoom: 1.0,
        time: 0.0,
        pen: None,
    }
}

pub trait IntoValue {
    fn into_value(self) -> Value;
}

impl IntoValue for Value {
    fn into_value(self) -> Value {
        self
    }
}

impl IntoValue for f64 {
    fn into_value(self) -> Value {
        Value::Number(self)
    }
}

impl IntoValue for f32 {
    fn into_value(self) -> Value {
        Value::Number(f64::from(self))
    }
}

impl IntoValue for i32 {
    fn into_value(self) -> Value {
        Value::Number(f64::from(self))
    }
}

impl IntoValue for u32 {
    fn into_value(self) -> Value {
        Value::Number(f64::from(self))
    }
}

impl IntoValue for bool {
    fn into_value(self) -> Value {
        Value::Bool(self)
    }
}

impl IntoValue for &str {
    fn into_value(self) -> Value {
        Value::Text(self.into())
    }
}

impl IntoValue for String {
    fn into_value(self) -> Value {
        Value::Text(self)
    }
}

impl IntoValue for craft_plugin::Gradient {
    fn into_value(self) -> Value {
        Value::Gradient(self)
    }
}

impl<const N: usize> IntoValue for [f64; N] {
    fn into_value(self) -> Value {
        Value::List(self.to_vec())
    }
}

impl<const N: usize> IntoValue for [f32; N] {
    fn into_value(self) -> Value {
        Value::List(self.iter().map(|v| f64::from(*v)).collect())
    }
}

fn fields(params: &serde_json::Value) -> Result<Vec<(String, Value)>, String> {
    let object = params.as_object().ok_or_else(|| format!("parameters must be a JSON object such as {{\"radius\": 20}}, not {params}"))?;
    let field = |(id, value): (&String, &serde_json::Value)| {
        let read = value_of_json(value).ok_or_else(|| format!("parameter `{id}`: {value} is not a number, bool, text or list of numbers"));
        read.map(|read| (id.clone(), read))
    };
    object.iter().map(field).collect()
}

pub fn value_of_json(value: &serde_json::Value) -> Option<Value> {
    Some(match value {
        serde_json::Value::Bool(b) => Value::Bool(*b),
        serde_json::Value::Number(n) => Value::Number(n.as_f64()?),
        serde_json::Value::String(s) => Value::Text(s.clone()),
        serde_json::Value::Array(items) => Value::List(items.iter().map(serde_json::Value::as_f64).collect::<Option<_>>()?),
        serde_json::Value::Object(_) => Value::Gradient(serde_json::from_value(value.clone()).ok()?),
        serde_json::Value::Null => return None,
    })
}

type Reply = Arc<dyn Fn(&serde_json::Value) -> Result<serde_json::Value, String> + Send + Sync>;
type Frames = Arc<dyn Fn(&FrameRequest) -> Result<Picture, String> + Send + Sync>;
type SourceFrames = Arc<dyn Fn(f64) -> Picture + Send + Sync>;
type ParamFrames = Arc<dyn Fn(f64) -> serde_json::Value + Send + Sync>;
type Sound = Arc<dyn Fn(&AudioRequest) -> Result<Samples, String> + Send + Sync>;

#[derive(Default)]
struct Recorder {
    commands: Vec<(String, serde_json::Value)>,
    answers: BTreeMap<String, Reply>,
    notes: Vec<String>,
    clipboard: String,
    frames: Option<Frames>,
    sound: Option<Sound>,
    data: Vec<(Place, crate::data::Data)>,
    panels: Vec<PanelRequest>,
    command_states: Vec<CommandState>,
    doc: FakeDoc,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandState {
    pub command: String,
    pub enabled: bool,
    pub checked: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PanelRequest {
    pub panel: String,
    pub instance: Option<String>,
    pub open: bool,
}

fn own(place: Place) -> Place {
    if place == Place::OwnLayer { Place::Layer(RENDER_LAYER) } else { place }
}

struct TestHost<'a> {
    recorder: &'a Mutex<Recorder>,
    source: Option<&'a Picture>,
    layers: Option<&'a BTreeMap<String, Picture>>,
    masks: &'a [MaskPath],
    aux: Option<&'a AuxPlanes>,
    scene: Option<&'a Scene>,
    other_frames: Option<(&'a SourceFrames, [u32; 4])>,
    params: Option<&'a BTreeMap<String, Value>>,
    render: Option<(&'a Render<'a>, &'a RasterCx)>,
    layer_size: [f64; 2],
    spec: Option<&'a EffectSpec>,
    cancel: Option<&'a Arc<AtomicBool>>,
    schema: Schema,
}

fn doc_schema(plugin: &TestPlugin) -> Schema {
    let document = plugin.recorder.lock().map(|recorder| recorder.doc.schema.clone());
    let mut schema = document.unwrap_or_else(|_| motion::schema("testcraft"));
    let own = plugin.plugin.contributions().effects.iter().flat_map(motion::effect_props);
    schema.add_props(motion::EFFECT, own).ok();
    schema
}

impl<'a> TestHost<'a> {
    fn bare(plugin: &'a TestPlugin) -> TestHost<'a> {
        TestHost {
            recorder: &plugin.recorder,
            source: None,
            layers: None,
            masks: &[],
            aux: None,
            scene: None,
            other_frames: None,
            params: None,
            render: None,
            layer_size: [0.0; 2],
            spec: None,
            cancel: None,
            schema: doc_schema(plugin),
        }
    }
}

impl TestHost<'_> {
    fn host_effect(&self) -> Option<&EffectSpec> {
        self.spec
    }

    fn host_access(&self, _command: &str, _params: &serde_json::Value) -> Access {
        Access::Free
    }

    fn host_command(&mut self, id: &str, params: serde_json::Value) -> Result<serde_json::Value, String> {
        let reply = {
            let mut recorder = self.recorder.lock().map_err(|_| "the test host panicked earlier")?;
            recorder.commands.push((id.to_string(), params.clone()));
            recorder.answers.get(id).cloned()
        };
        reply.map_or(Ok(serde_json::Value::Null), |reply| reply(&params))
    }

    fn host_notify(&mut self, message: &str) {
        if let Ok(mut recorder) = self.recorder.lock() {
            recorder.notes.push(message.to_string());
        }
    }

    fn host_panel(&mut self, panel: &str, instance: Option<&str>, open: bool) -> Result<(), String> {
        let request = PanelRequest { panel: panel.into(), instance: instance.map(str::to_string), open };
        self.recorder.lock().map(|mut recorder| recorder.panels.push(request)).map_err(|_| "the test host panicked earlier".into())
    }

    fn host_command_state(&mut self, command: &str, enabled: bool, checked: Option<bool>) -> Result<(), String> {
        let state = CommandState { command: command.into(), enabled, checked };
        self.recorder.lock().map(|mut recorder| recorder.command_states.push(state)).map_err(|_| "the test host panicked earlier".into())
    }

    fn host_layer(&mut self, param: &str, _comp_time: Option<f64>) -> Option<Pixels> {
        self.layers?.get(param).map(Picture::pixels)
    }

    fn host_source(&mut self, layer_time: f64) -> Option<Pixels> {
        match self.other_frames {
            Some((frames, pad)) => Some(frames(layer_time).padded(pad).pixels()),
            None => self.source.map(Picture::pixels),
        }
    }

    fn host_masks(&mut self) -> Vec<MaskPath> {
        self.masks.to_vec()
    }

    fn host_mask_coverage(&mut self, mask: Option<u32>, rows: Option<[u32; 2]>, size: Option<[u32; 2]>) -> Result<Option<crate::Coverage>, String> {
        let frame = self.source.map_or([0, 0], |source| [source.width, source.height]);
        Ok(crate::combine_masks(self.masks, mask, frame, rows, size))
    }

    fn host_aux(&mut self, channels: &[Channel], rows: Option<[u32; 2]>, size: Option<[u32; 2]>) -> Result<Option<AuxPlanes>, String> {
        let Some(aux) = self.aux else { return Ok(None) };
        let [width, height] = size.unwrap_or([aux.width, aux.height]);
        let [first, count] = rows.unwrap_or([0, height]);
        let rows = first.min(height)..first.saturating_add(count).min(height);
        let asked: Vec<Channel> = aux.planes.iter().map(|(channel, _)| channel.clone()).filter(|channel| channels.contains(channel)).collect();
        Channel::read_bytes(width, rows.len() as u32, &asked)?;
        let sample = |(channel, plane): &(Channel, Vec<f32>)| {
            let n = channel.components();
            let at = |at: u32, side: u32, of: u32| ((f64::from(at) + 0.5) * f64::from(of) / f64::from(side.max(1))) as usize;
            let plane = rows
                .clone()
                .flat_map(|y| (0..width).map(move |x| (at(x, width, aux.width), at(y, height, aux.height))))
                .flat_map(|(x, y)| (0..n).map(move |c| plane.get((y * aux.width as usize + x) * n + c).copied().unwrap_or_default()))
                .collect();
            (channel.clone(), plane)
        };
        let planes = aux.planes.iter().filter(|(channel, _)| channels.contains(channel)).map(sample).collect();
        Ok(Some(AuxPlanes { width, height: rows.len() as u32, planes }))
    }

    fn host_frame(&mut self, request: &FrameRequest) -> Result<Pixels, String> {
        crate::check_frame(request)?;
        let frames = self.recorder.lock().map_err(|_| "the test host panicked earlier")?.frames.clone();
        if let Some(frames) = frames {
            return frames(request).map(|picture| picture.pixels());
        }
        let scale = request.scale.clamp(1.0 / 64.0, 1.0);
        let [width, height] = [320.0, 180.0].map(|side: f64| (side * scale).round().max(1.0) as u32);
        Ok(Pattern::Photo.picture(width, height).pixels())
    }

    fn host_audio(&mut self, request: &AudioRequest) -> Result<Samples, String> {
        let sound = self.recorder.lock().map_err(|_| "the test host panicked earlier")?.sound.clone();
        sound.ok_or("audio is not available here")?(request)
    }

    fn host_scene(&mut self) -> Option<Scene> {
        Some(self.scene.cloned().unwrap_or_else(|| Scene::centred(self.layer_size)))
    }

    fn host_scene_at(&mut self, _comp_time: f64) -> Option<Scene> {
        self.host_scene()
    }

    fn host_placement(&mut self, param: &str) -> Option<LayerPlacement> {
        let (render, _) = self.render?;
        render.placements.get(param).copied()
    }

    fn host_params_at(&mut self, layer_time: f64) -> Option<ParamsAt> {
        let (render, cx) = self.render?;
        render.read_at(layer_time, cx)
    }

    fn host_cancel(&self) -> Option<Arc<AtomicBool>> {
        self.cancel.cloned()
    }

    fn host_clipboard(&mut self) -> Result<String, String> {
        self.recorder.lock().map(|recorder| recorder.clipboard.clone()).map_err(|_| "the test host panicked earlier".into())
    }

    fn host_set_clipboard(&mut self, text: &str) -> Result<(), String> {
        self.recorder.lock().map(|mut recorder| recorder.clipboard = text.to_string()).map_err(|_| "the test host panicked earlier".into())
    }

    fn host_data(&mut self, _plugin: &str, place: Place, key: &str) -> Result<Option<Vec<u8>>, String> {
        let recorder = self.recorder.lock().map_err(|_| "the test host panicked earlier")?;
        Ok(recorder.data.iter().find(|(at, _)| *at == own(place)).and_then(|(_, keys)| keys.get(key)).map(|value| value.to_vec()))
    }

    fn host_set_data(&mut self, _plugin: &str, place: Place, key: &str, value: Option<Vec<u8>>) -> Result<(), String> {
        let mut recorder = self.recorder.lock().map_err(|_| "the test host panicked earlier")?;
        let place = own(place);
        let elsewhere = recorder.data.iter().filter(|(at, _)| *at != place).map(|(_, keys)| crate::data::size(keys)).sum();
        if !recorder.data.iter().any(|(at, _)| *at == place) {
            recorder.data.push((place, crate::data::Data::new()));
        }
        let keys = recorder.data.iter_mut().find(|(at, _)| *at == place).map(|(_, keys)| keys).ok_or("the test host lost a place")?;
        crate::data::write(keys, elsewhere, key, value.map(Into::into))
    }

    fn host_doc_read(&mut self, reads: &[craft_plugin::doc_core::DocRead]) -> Result<Vec<craft_plugin::doc_core::DocInfo>, String> {
        self.recorder.lock().map_err(|_| "the test host panicked earlier")?.doc.read(reads)
    }

    fn host_doc_edit(&mut self, edit: &craft_plugin::doc_core::DocEdit) -> Result<Vec<craft_plugin::doc_core::DocMade>, String> {
        let mut recorder = self.recorder.lock().map_err(|_| "the test host panicked earlier")?;
        let Recorder { doc, commands, answers, .. } = &mut *recorder;
        doc.apply_edit(edit, |id, params| {
            commands.push((id.to_string(), params.clone()));
            answers.get(id).map_or(Ok(serde_json::Value::Null), |reply| reply(params))
        })
    }
}

impl crate::CoreHost for TestHost<'_> {
    fn revision(&self) -> u64 {
        0
    }

    fn access(&self, _a_command: &str, _a_params: &serde_json::Value) -> crate::Access {
        self.host_access(_a_command, _a_params)
    }

    fn command(&mut self, _a_id: &str, _a_params: serde_json::Value) -> crate::Answer<serde_json::Value> {
        crate::Answer::from(self.host_command(_a_id, _a_params))
    }

    fn notify(&mut self, _a_message: &str) {
        self.host_notify(_a_message)
    }

    fn pick_file(&mut self, _a_request: &craft_plugin::PickFile) -> crate::Answer<Option<std::path::PathBuf>> {
        crate::Answer::Refused("a file dialog is not available here".into())
    }

    fn form(&mut self, _a_form: &craft_plugin::Form) -> crate::Answer<Option<std::collections::BTreeMap<String, craft_plugin::Value>>> {
        crate::Answer::Refused("a form cannot open here".into())
    }

    fn command_state(&mut self, _a_command: &str, _a_enabled: bool, _a_checked: Option<bool>) -> Result<(), String> {
        self.host_command_state(_a_command, _a_enabled, _a_checked)
    }

    fn panel(&mut self, _a_panel: &str, _a_instance: Option<&str>, _a_open: bool) -> Result<(), String> {
        self.host_panel(_a_panel, _a_instance, _a_open)
    }

    fn project_closed(&self) -> Option<std::sync::Arc<std::sync::atomic::AtomicBool>> {
        None
    }

    fn cancel(&self) -> Option<std::sync::Arc<std::sync::atomic::AtomicBool>> {
        self.host_cancel()
    }

    fn clipboard(&mut self) -> Result<String, String> {
        self.host_clipboard()
    }

    fn set_clipboard(&mut self, _a_text: &str) -> Result<(), String> {
        self.host_set_clipboard(_a_text)
    }

    fn data(&mut self, _a_plugin: &str, _a_place: craft_plugin::Place, _a_key: &str) -> Result<Option<Vec<u8>>, String> {
        self.host_data(_a_plugin, _a_place, _a_key)
    }

    fn set_data(&mut self, _a_plugin: &str, _a_place: craft_plugin::Place, _a_key: &str, _a_value: Option<Vec<u8>>) -> Result<(), String> {
        self.host_set_data(_a_plugin, _a_place, _a_key, _a_value)
    }
}

impl crate::DocHost for TestHost<'_> {
    fn schema(&self) -> &craft_plugin::doc_core::Schema {
        &self.schema
    }

    fn kind_of(&self, node: craft_plugin::doc_core::NodeRef) -> Option<String> {
        self.recorder.lock().ok()?.doc.kind_of(node)
    }

    fn read(&mut self, _a_reads: &[craft_plugin::doc_core::DocRead]) -> Result<Vec<craft_plugin::doc_core::DocInfo>, String> {
        self.host_doc_read(_a_reads)
    }

    fn edit(&mut self, _a_edit: &craft_plugin::doc_core::DocEdit) -> Result<Vec<craft_plugin::doc_core::DocMade>, String> {
        self.host_doc_edit(_a_edit)
    }
}

impl crate::RasterHost for TestHost<'_> {
    fn file(&mut self, param: &str) -> Result<Vec<u8>, String> {
        let Some(Value::File(saved)) = self.params.and_then(|params| params.get(param)) else { return Err(format!("`{param}` names no file")) };
        let now = crate::file_ref(Path::new(&saved.path)).map_err(|error| format!("{}: {error}", saved.path))?;
        if now.digest != saved.digest {
            return Err(format!("`{}` changed since it was saved; relink it", saved.path));
        }
        std::fs::read(&saved.path).map_err(|error| format!("{}: {error}", saved.path))
    }

    fn effect(&self) -> &craft_plugin::EffectSpec {
        match self.host_effect() {
            Some(spec) => spec,
            None => any_effect(),
        }
    }

    fn layer(&mut self, _a_param: &str) -> Option<crate::Pixels> {
        self.host_layer(_a_param, None)
    }

    fn masks(&mut self) -> Vec<craft_plugin::MaskPath> {
        self.host_masks()
    }

    fn mask_coverage(
        &mut self,
        _a_mask: Option<u32>,
        _a_rows: Option<[u32; 2]>,
        _a_size: Option<[u32; 2]>,
    ) -> Result<Option<crate::Coverage>, String> {
        self.host_mask_coverage(_a_mask, _a_rows, _a_size)
    }

    fn aux(
        &mut self,
        _a_channels: &[craft_plugin::Channel],
        _a_rows: Option<[u32; 2]>,
        _a_size: Option<[u32; 2]>,
    ) -> Result<Option<crate::AuxPlanes>, String> {
        self.host_aux(_a_channels, _a_rows, _a_size)
    }

    fn read_key(&mut self, _a_read: &craft_plugin::Read) -> u64 {
        0
    }

    fn finish(&mut self, _a_written: &mut [craft_plugin::Pixel]) {}

    fn finish_writes(&self) -> bool {
        true
    }
}

impl crate::TimeReadsHost for TestHost<'_> {
    fn layer_at(&mut self, _a_param: &str, _a_comp_time: f64) -> Option<crate::Pixels> {
        self.host_layer(_a_param, Some(_a_comp_time))
    }

    fn source(&mut self, _a_layer_time: f64) -> Option<crate::Pixels> {
        self.host_source(_a_layer_time)
    }

    fn params_at(&mut self, _a_layer_time: f64) -> Option<craft_plugin::ParamsAt> {
        self.host_params_at(_a_layer_time)
    }

    fn frame(&mut self, _a_request: &craft_plugin::FrameRequest) -> Result<crate::Pixels, String> {
        self.host_frame(_a_request)
    }

    fn audio(&mut self, _a_request: &craft_plugin::AudioRequest) -> Result<crate::Samples, String> {
        self.host_audio(_a_request)
    }
}

impl crate::SceneHost for TestHost<'_> {
    fn scene(&mut self) -> Option<craft_plugin::Scene> {
        self.host_scene()
    }

    fn scene_at(&mut self, _a_comp_time: f64) -> Option<craft_plugin::Scene> {
        self.host_scene_at(_a_comp_time)
    }

    fn placement(&mut self, _a_param: &str, _a_comp_time: Option<f64>) -> Option<craft_plugin::LayerPlacement> {
        self.host_placement(_a_param)
    }
}

impl crate::CoreCallHost for TestHost<'_> {
    fn doc(&mut self) -> Option<&mut dyn crate::DocHost> {
        Some(self)
    }

    fn time(&mut self) -> Option<&mut dyn crate::TimeReadsHost> {
        Some(self)
    }
}

impl crate::RasterCallHost for TestHost<'_> {
    fn time(&mut self) -> Option<&mut dyn crate::TimeReadsHost> {
        Some(self)
    }

    fn scene(&mut self) -> Option<&mut dyn crate::SceneHost> {
        Some(self)
    }
}

pub struct TestPlugin {
    plugin: Plugin,
    recorder: Mutex<Recorder>,
    data: tempfile::TempDir,
}

pub fn probe_dir() -> &'static Path {
    Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/probe"))
}

fn manifest_dir() -> Result<PathBuf, String> {
    std::env::var_os("CARGO_MANIFEST_DIR").map(PathBuf::from).ok_or_else(|| "CARGO_MANIFEST_DIR is not set; run the test with cargo test".into())
}

fn data_dir(id: &str) -> Result<tempfile::TempDir, String> {
    tempfile::Builder::new().prefix(&format!("craft-plugin-test-{id}-")).tempdir().map_err(|e| format!("no temporary data folder: {e}"))
}

impl TestPlugin {
    pub fn of(plugin: fn() -> craft_plugin::Plugin) -> TestPlugin {
        TestPlugin::in_process(plugin).unwrap_or_else(|error| panic!("{error}"))
    }

    pub fn in_process(plugin: fn() -> craft_plugin::Plugin) -> Result<TestPlugin, String> {
        let dir = manifest_dir()?;
        let manifest = Bundle::manifest_of(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        let data = data_dir(&manifest.id)?;
        let plugin = Plugin::in_process(manifest, plugin(), dir, data.path().join("data"), Limits::default()).map_err(|e| e.to_string())?;
        Ok(TestPlugin { plugin, recorder: Mutex::default(), data })
    }

    /// [`TestPlugin::in_process`] with `manifest` given here rather than read from the crate's `plugin.json`.
    pub fn with_manifest(manifest: craft_plugin::Manifest, plugin: craft_plugin::Plugin) -> Result<TestPlugin, String> {
        let data = data_dir(&manifest.id)?;
        let plugin =
            Plugin::in_process(manifest, plugin, data.path().into(), data.path().join("data"), Limits::default()).map_err(|e| e.to_string())?;
        Ok(TestPlugin { plugin, recorder: Mutex::default(), data })
    }

    pub fn load(bundle: &Bundle) -> Result<TestPlugin, String> {
        TestPlugin::try_load(bundle).map_err(|error| error.to_string())
    }

    /// [`TestPlugin::load`] with the error the app gets, so a caller can tell its kinds apart.
    pub fn try_load(bundle: &Bundle) -> Result<TestPlugin, PluginError> {
        let data = data_dir(&bundle.manifest.id).map_err(PluginError::Failed)?;
        let plugin = Plugin::load(bundle, bundle.manifest.permissions.clone(), data.path().join("data"), Limits::default())?;
        Ok(TestPlugin { plugin, recorder: Mutex::default(), data })
    }

    pub fn plugin(&self) -> &Plugin {
        &self.plugin
    }

    pub fn data_dir(&self) -> PathBuf {
        self.data.path().join("data")
    }

    pub fn render(&self, effect: &str) -> Render<'_> {
        Render {
            plugin: self,
            effect: effect.to_string(),
            set: Vec::new(),
            pattern: Pattern::Photo,
            size: [320, 180],
            input: None,
            layers: BTreeMap::new(),
            masks: Vec::new(),
            aux: None,
            scene: None,
            placements: BTreeMap::new(),
            other_frames: None,
            keyed: None,
            history: Some(0),
            refused: Arc::default(),
            time: 0.0,
            scale: 1.0,
            float: false,
            tolerance: 1,
            error: None,
            context: RasterCx::default(),
            cancel: None,
        }
    }

    pub fn answer(&self, command: &str, reply: serde_json::Value) {
        self.reply(command, move |_| Ok(reply.clone()));
    }

    pub fn reply(&self, command: &str, reply: impl Fn(&serde_json::Value) -> Result<serde_json::Value, String> + Send + Sync + 'static) {
        if let Ok(mut recorder) = self.recorder.lock() {
            recorder.answers.insert(command.to_string(), Arc::new(reply));
        }
    }

    pub fn frames(&self, frames: impl Fn(&FrameRequest) -> Result<Picture, String> + Send + Sync + 'static) {
        if let Ok(mut recorder) = self.recorder.lock() {
            recorder.frames = Some(Arc::new(frames));
        }
    }

    /// What the plugin hears when it asks for audio; without it the app has none to give.
    pub fn audio(&self, audio: impl Fn(&AudioRequest) -> Result<Samples, String> + Send + Sync + 'static) {
        if let Ok(mut recorder) = self.recorder.lock() {
            recorder.sound = Some(Arc::new(audio));
        }
    }

    pub fn data(&self, place: Place, key: &str) -> Option<Vec<u8>> {
        TestHost::bare(self).data("", place, key).ok().flatten()
    }

    pub fn set_data(&self, place: Place, key: &str, value: &[u8]) -> Result<(), String> {
        TestHost::bare(self).set_data("", place, key, Some(value.to_vec()))
    }

    /// The document the plugin reads and edits through `craft_plugin::doc`. Its reads and edits are checked against
    /// its schema with the params of the plugin's own effects added.
    pub fn doc(&self) -> FakeDoc {
        self.recorder.lock().map(|recorder| recorder.doc.clone()).unwrap_or_default()
    }

    pub fn set_doc(&self, doc: FakeDoc) {
        if let Ok(mut recorder) = self.recorder.lock() {
            recorder.doc = doc;
        }
    }

    pub fn commands(&self) -> Vec<(String, serde_json::Value)> {
        self.recorder.lock().map(|recorder| recorder.commands.clone()).unwrap_or_default()
    }

    pub fn notes(&self) -> Vec<String> {
        self.recorder.lock().map(|recorder| recorder.notes.clone()).unwrap_or_default()
    }

    pub fn panel_requests(&self) -> Vec<PanelRequest> {
        self.recorder.lock().map(|recorder| recorder.panels.clone()).unwrap_or_default()
    }

    pub fn command_states(&self) -> Vec<CommandState> {
        self.recorder.lock().map(|recorder| recorder.command_states.clone()).unwrap_or_default()
    }

    pub fn logs(&self) -> Vec<String> {
        self.plugin.logs(0).into_iter().map(|line| line.message).collect()
    }

    pub fn command(&self, id: &str) -> Result<(), String> {
        self.run(id, craft_plugin::Invoke::default()).map(drop)
    }

    /// Runs a command as the app would from `invoke.from`, with its clicked nodes, keys and automation args, and
    /// returns what the command returns.
    pub fn run(&self, id: &str, invoke: craft_plugin::Invoke) -> Result<serde_json::Value, String> {
        self.plugin.run_command(&mut TestHost::bare(self), id, invoke).map_err(|e| e.to_string())
    }

    /// Sends an app event to the plugin's listeners, as the app does with no panel open.
    pub fn event(&self, event: AppEvent) -> Result<(), String> {
        self.plugin.event(&mut TestHost::bare(self), event, craft_plugin::Invoke::default()).map_err(|e| e.to_string())
    }

    /// Runs timer `name` once; `Ok(false)` when it is still running elsewhere.
    pub fn timer(&self, name: &str) -> Result<bool, String> {
        self.plugin.timer(&mut TestHost::bare(self), name, craft_plugin::Invoke::default()).map_err(|e| e.to_string())
    }

    pub fn press(&self, effect: &str, param: &str) -> Result<(), String> {
        let call = Call::Raster(RasterCall::Button { effect: effect.into(), param: param.into(), instance: 1, layer: 1 });
        self.plugin.call::<serde_json::Value>(&call, None, crate::CallHost::Raster(&mut TestHost::bare(self))).map(|_| ()).map_err(|e| e.to_string())
    }

    pub fn task(&self, id: &str, args: serde_json::Value) -> Result<serde_json::Value, String> {
        self.wait(self.start(id, args)?)
    }

    pub fn start(&self, id: &str, args: serde_json::Value) -> Result<u64, String> {
        self.plugin.start(id, args, &TestHost::bare(self)).map_err(|e| e.to_string())
    }

    pub fn cancel(&self, task: u64) -> bool {
        self.plugin.cancel(task)
    }

    pub fn wait(&self, started: u64) -> Result<serde_json::Value, String> {
        let mut host = TestHost::bare(self);
        let deadline = Instant::now() + TASK_WAIT;
        loop {
            self.plugin.pump(&mut host);
            let state = self.plugin.tasks().into_iter().find(|state| state.id == started).ok_or(format!("task {started} is gone"))?;
            match state.status {
                TaskStatus::Done => return Ok(state.result.unwrap_or_default()),
                TaskStatus::Cancelled => return Err(format!("task {started} was cancelled")),
                TaskStatus::Failed => return Err(state.error.unwrap_or_else(|| format!("task {started} stopped"))),
                TaskStatus::Running if Instant::now() > deadline => return Err(format!("task {started} ran longer than {} s", TASK_WAIT.as_secs())),
                TaskStatus::Running => std::thread::sleep(Duration::from_millis(1)),
            }
        }
    }

    pub fn migrate(&self, effect: &str, from: u32, values: BTreeMap<String, Value>) -> Result<BTreeMap<String, Value>, String> {
        let call = Call::Core(CoreCall::Migrate { effect: effect.into(), from, values });
        self.plugin.call(&call, None, crate::CallHost::Core(&mut TestHost::bare(self))).map_err(|e| e.to_string())
    }

    pub fn tool(&self, id: &str, event: ToolEvent) -> Result<Overlay, String> {
        self.plugin
            .call(&Call::Core(CoreCall::Tool { tool: id.into(), event }), None, crate::CallHost::Core(&mut TestHost::bare(self)))
            .map_err(|e| e.to_string())
    }

    pub fn panel(&self, id: &str) -> Result<PanelTest<'_>, String> {
        self.open_panel(id, None)
    }

    pub fn panel_for(&self, id: &str, instance: &str) -> Result<PanelTest<'_>, String> {
        self.open_panel(id, Some(instance.to_string()))
    }

    fn open_panel(&self, id: &str, instance: Option<String>) -> Result<PanelTest<'_>, String> {
        PanelTest::open(self, id, instance)
    }

    fn spec(&self, effect: &str) -> Result<&EffectSpec, String> {
        let effects = &self.plugin.contributions().effects;
        effects.iter().find(|spec| spec.id == effect).ok_or_else(|| {
            let known: Vec<&str> = effects.iter().map(|spec| spec.id.as_str()).collect();
            format!("this plugin has no effect `{effect}`; its effects are {known:?}")
        })
    }
}

const TIME_CHECK_STEP: f64 = 0.5;

fn padded_aux(aux: &AuxPlanes, [left, top, right, bottom]: [u32; 4]) -> AuxPlanes {
    let (width, height) = (aux.width + left + right, aux.height + top + bottom);
    let pad = |(channel, plane): &(Channel, Vec<f32>)| {
        let n = channel.components();
        let outside = if *channel == Channel::Depth { craft_plugin::AUX_BACKGROUND_DEPTH } else { 0.0 };
        let mut out = vec![outside; width as usize * height as usize * n];
        for (y, row) in plane.chunks_exact((aux.width as usize * n).max(1)).take(aux.height as usize).enumerate() {
            let start = ((y + top as usize) * width as usize + left as usize) * n;
            out[start..start + row.len()].copy_from_slice(row);
        }
        (channel.clone(), out)
    };
    AuxPlanes { width, height, planes: aux.planes.iter().map(pad).collect() }
}

#[derive(Clone)]
pub struct Render<'a> {
    plugin: &'a TestPlugin,
    effect: String,
    set: Vec<(String, Value)>,
    pattern: Pattern,
    size: [u32; 2],
    input: Option<Picture>,
    layers: BTreeMap<String, Picture>,
    masks: Vec<MaskPath>,
    aux: Option<AuxPlanes>,
    scene: Option<Scene>,
    placements: BTreeMap<String, LayerPlacement>,
    other_frames: Option<SourceFrames>,
    keyed: Option<ParamFrames>,
    history: Option<u64>,
    refused: Arc<Mutex<Option<String>>>,
    time: f64,
    scale: f64,
    float: bool,
    tolerance: u8,
    error: Option<String>,
    context: RasterCx,
    cancel: Option<Arc<AtomicBool>>,
}

impl Render<'_> {
    pub fn set(mut self, id: &str, value: impl IntoValue) -> Self {
        self.set.push((id.to_string(), value.into_value()));
        self
    }

    pub fn with(mut self, params: serde_json::Value) -> Self {
        match fields(&params) {
            Ok(fields) => self.set.extend(fields),
            Err(why) => self.error = Some(why),
        }
        self
    }

    pub fn on(mut self, pattern: Pattern) -> Self {
        self.pattern = pattern;
        self
    }

    pub fn input(mut self, picture: Picture) -> Self {
        self.input = Some(picture);
        self
    }

    pub fn size(mut self, width: u32, height: u32) -> Self {
        self.size = [width, height];
        self
    }

    pub fn source(&self) -> Picture {
        self.input.clone().unwrap_or_else(|| self.pattern.picture(self.size[0], self.size[1]))
    }

    pub fn layer(mut self, param: &str, picture: Picture) -> Self {
        self.layers.insert(param.to_string(), picture);
        self
    }

    pub fn mask(mut self, points: &[[f64; 2]], closed: bool) -> Self {
        self.masks.push(MaskPath::polyline(&format!("Mask {}", self.masks.len() + 1), points, closed));
        self
    }

    pub fn mask_path(mut self, mask: MaskPath) -> Self {
        self.masks.push(mask);
        self
    }

    pub fn aux(mut self, planes: AuxPlanes) -> Self {
        self.aux = Some(planes);
        self
    }

    /// The scene the effect reads at every time; without one it is a camera centred on the layer.
    pub fn scene(mut self, scene: Scene) -> Self {
        self.scene = Some(scene);
        self
    }

    /// Where the layer that layer parameter `param` chooses sits, at every comp time; a parameter without one has no
    /// placement.
    pub fn placement(mut self, param: &str, placement: LayerPlacement) -> Self {
        self.placements.insert(param.to_string(), placement);
        self
    }

    pub fn source_at(mut self, frames: impl Fn(f64) -> Picture + Send + Sync + 'static) -> Self {
        self.other_frames = Some(Arc::new(frames));
        self
    }

    /// What the effect reads at another layer time: `params` gives, as the object [`Render::with`] takes, the
    /// parameters that differ then from this render's. Without it every time reads this render's parameters.
    pub fn params_at(mut self, params: impl Fn(f64) -> serde_json::Value + Send + Sync + 'static) -> Self {
        self.keyed = Some(Arc::new(params));
        self
    }

    /// The parameter history the effect reads, `Some(0)` unless set; `None` is an app that gives none.
    pub fn history(mut self, history: Option<u64>) -> Self {
        self.history = history;
        self
    }

    pub fn time(mut self, seconds: f64) -> Self {
        self.time = seconds;
        self
    }

    pub fn scale(mut self, scale: f64) -> Self {
        self.scale = scale;
        self
    }

    pub fn float(mut self) -> Self {
        self.float = true;
        self
    }

    pub fn seed(mut self, seed: u32) -> Self {
        self.context.seed = seed;
        self
    }

    pub fn pixel_aspect(mut self, aspect: f64) -> Self {
        self.context.pixel_aspect = PixelAspect(aspect);
        self
    }

    pub fn working_space(mut self, space: WorkingSpace) -> Self {
        self.context.space = space;
        self
    }

    pub fn shutter(mut self, shutter: Shutter) -> Self {
        self.context.time.get_or_insert_default().shutter = Some(shutter);
        self
    }

    pub fn span(mut self, start: f64, end: f64) -> Self {
        self.context.time.get_or_insert_default().span = Some([start, end]);
        self
    }

    pub fn comp_duration(mut self, seconds: f64) -> Self {
        self.context.time.get_or_insert_default().comp_duration = seconds;
        self
    }

    pub fn adjustment(mut self) -> Self {
        self.context.adjustment = true;
        self
    }

    /// Lets the test call the render off by setting `flag`, for example from a command reply the effect triggers.
    pub fn cancel(mut self, flag: Arc<AtomicBool>) -> Self {
        self.cancel = Some(flag);
        self
    }

    pub fn tolerance(mut self, levels: u8) -> Self {
        self.tolerance = levels;
        self
    }

    fn cx(&self, spec: &EffectSpec, source: &Picture, size: [u32; 2], offset: [f64; 2]) -> Result<RasterCx, String> {
        let layer_size = [f64::from(source.width), f64::from(source.height)].map(|side| side / self.scale);
        Ok(RasterCx {
            params: self.params(spec, layer_size, offset, &[])?,
            scale: self.scale,
            layer_size,
            offset,
            size,
            instance: 1,
            float: self.float,
            time: Some(TimeCx { time: self.time, comp_time: self.time, frame_rate: 30.0, ..self.context.time.unwrap_or_default() }),
            ..self.context.clone()
        })
    }

    fn params(
        &self,
        spec: &EffectSpec,
        layer_size: [f64; 2],
        offset: [f64; 2],
        keyed: &[(String, Value)],
    ) -> Result<BTreeMap<String, Value>, String> {
        let mut params: BTreeMap<String, Value> = spec
            .params
            .iter()
            .filter(|param| param.kind != craft_plugin::ParamKind::Button)
            .map(|param| (param.id.clone(), param.default_value(layer_size)))
            .collect();
        for (id, value) in self.set.iter().chain(keyed) {
            let Some(param) = spec.params.iter().find(|param| param.id == *id) else {
                let known: Vec<&str> = spec.params.iter().map(|param| param.id.as_str()).collect();
                return Err(format!("effect `{}` has no parameter `{id}`; its parameters are {known:?}", spec.id));
            };
            self.plugin.plugin().warn_dropped_stops(&spec.id, id, value);
            params.insert(id.clone(), param.fit(value.clone())?);
        }
        for param in &spec.params {
            let value = params.get_mut(&param.id);
            match (&param.kind, value) {
                (ParamKind::Point { .. } | ParamKind::Point3 { .. }, Some(Value::List(point))) => {
                    point.iter_mut().zip(offset).for_each(|(c, by)| *c = *c * self.scale + by);
                    point.iter_mut().skip(2).take(1).for_each(|z| *z *= self.scale);
                }
                (ParamKind::Layer, Some(value)) => *value = Value::Bool(self.layers.contains_key(&param.id)),
                _ => {}
            }
        }
        Ok(params)
    }

    fn read_at(&self, layer_time: f64, cx: &RasterCx) -> Option<ParamsAt> {
        let params = match &self.keyed {
            Some(keyed) => {
                let read =
                    fields(&keyed(layer_time)).and_then(|keyed| self.params(self.plugin.spec(&self.effect)?, cx.layer_size, cx.offset, &keyed));
                match read {
                    Ok(params) => params,
                    Err(why) => {
                        if let Ok(mut refused) = self.refused.lock() {
                            *refused = Some(format!("at {layer_time} s: {why}"));
                        }
                        return None;
                    }
                }
            }
            None => cx.params.clone(),
        };
        Some(ParamsAt { params, history: self.history, comp_time: None })
    }

    fn refusal(&self) -> Result<(), String> {
        self.refused.lock().ok().and_then(|mut refused| refused.take()).map_or(Ok(()), Err)
    }

    pub fn layout(&self) -> Result<Layout, String> {
        self.layout_on(&self.source())
    }

    fn layout_on(&self, source: &Picture) -> Result<Layout, String> {
        let spec = self.plugin.spec(&self.effect)?;
        let cx = self.cx(spec, source, [source.width, source.height], [0.0; 2])?;
        let mut host = self.host(source, &self.layers, &self.masks, self.aux.as_ref(), &cx, [0; 4]);
        let layout = self.plugin.plugin.call(
            &Call::Raster(RasterCall::Layout { effect: self.effect.clone(), cx: cx.clone() }),
            None,
            crate::CallHost::Raster(&mut host),
        );
        self.refusal()?;
        let layout: Layout = layout.map_err(|e| e.to_string())?;
        Ok(Layout { padding: layout.padding.map(|side| side.min(MAX_PADDING)), ..layout })
    }

    pub fn overlay(&self) -> Result<Overlay, String> {
        let source = self.source();
        let spec = self.plugin.spec(&self.effect)?;
        let cx = RasterCx { scale: 1.0, ..self.cx(spec, &source, [source.width, source.height], [0.0; 2])? };
        let mut host = self.host(&source, &self.layers, &self.masks, self.aux.as_ref(), &cx, [0; 4]);
        let overlay = self.plugin.plugin.call(
            &Call::Raster(RasterCall::Overlay { effect: self.effect.clone(), cx: cx.clone() }),
            None,
            crate::CallHost::Raster(&mut host),
        );
        self.refusal()?;
        overlay.map_err(|e| e.to_string())
    }

    fn host<'h>(
        &'h self,
        source: &'h Picture,
        layers: &'h BTreeMap<String, Picture>,
        masks: &'h [MaskPath],
        aux: Option<&'h AuxPlanes>,
        cx: &'h RasterCx,
        pad: [u32; 4],
    ) -> TestHost<'h> {
        TestHost {
            recorder: &self.plugin.recorder,
            source: Some(source),
            layers: Some(layers),
            masks,
            aux,
            scene: self.scene.as_ref(),
            other_frames: self.other_frames.as_ref().map(|frames| (frames, pad)),
            params: Some(&cx.params),
            render: Some((self, cx)),
            layer_size: cx.layer_size,
            spec: self.plugin.spec(&self.effect).ok(),
            cancel: self.cancel.as_ref(),
            schema: doc_schema(self.plugin),
        }
    }

    pub fn time_check(&self) -> Result<(), String> {
        if self.plugin.spec(&self.effect)?.time_dependent {
            return Ok(());
        }
        let later = Render { time: self.time + TIME_CHECK_STEP, ..self.clone() };
        if self.run()? != later.run()? {
            return Err(format!(
                "effect `{}` renders differently at {} s and at {} s but does not say it depends on time, so the app would show a stale cached frame: add `.time_dependent()` to its EffectSpec",
                self.effect, self.time, later.time
            ));
        }
        Ok(())
    }

    pub fn run(&self) -> Result<Picture, String> {
        self.timed(1).map(|(picture, _)| picture)
    }

    pub fn timed(&self, rounds: u32) -> Result<(Picture, Duration), String> {
        if let Some(error) = &self.error {
            return Err(error.clone());
        }
        let spec = self.plugin.spec(&self.effect)?;
        let unpadded = self.source();
        let layout = self.layout_on(&unpadded)?;
        let pad = layout.padding;
        let source = unpadded.padded(pad);
        let layers: BTreeMap<String, Picture> = self.layers.iter().map(|(id, picture)| (id.clone(), picture.padded(pad))).collect();
        let shift = [f64::from(pad[0]), f64::from(pad[1])];
        let masks: Vec<MaskPath> = self
            .masks
            .iter()
            .map(|mask| {
                let placed =
                    |points: &[[f64; 2]], by: [f64; 2]| points.iter().map(|p| [p[0] * self.scale + by[0], p[1] * self.scale + by[1]]).collect();
                MaskPath {
                    points: placed(&mask.points, shift),
                    vertices: placed(&mask.vertices, shift),
                    ins: placed(&mask.ins, [0.0; 2]),
                    outs: placed(&mask.outs, [0.0; 2]),
                    feather: mask.feather.map(|side| side * self.scale),
                    expansion: mask.expansion * self.scale,
                    ..mask.clone()
                }
            })
            .collect();
        let cx = self.cx(spec, &unpadded, [source.width, source.height], shift)?;
        let aux = self.aux.as_ref().map(|aux| padded_aux(aux, pad));
        let host = || self.host(&source, &layers, &masks, aux.as_ref(), &cx, pad);
        let plan = layout.gpu.as_ref().filter(|plan| layout.cpu && plan.runs_on_cpu());
        let render = |reach: Option<u32>, plan: Option<&Plan>| {
            let mut pixels = source.pixels.clone();
            let started = Instant::now();
            let layout = Layout { reach, ..layout.clone() };
            let drawn = match plan {
                Some(plan) => self.plugin.plugin.run_passes(&self.effect, &cx, plan, &mut pixels, host).map(|()| Rect::of_size(cx.size)),
                None => self.plugin.plugin.render(&self.effect, &cx, &layout, None, &mut pixels, host),
            };
            self.refusal()?;
            let drawn = drawn.map_err(|e| e.to_string())?;
            if drawn != Rect::of_size(cx.size) {
                pixels = placed(&pixels, drawn, cx.size);
            }
            Ok::<_, String>((Picture { width: source.width, height: source.height, pixels }, started.elapsed()))
        };
        let (mut picture, mut best) = render(layout.reach, plan)?;
        for _ in 1..rounds {
            let (again, took) = render(layout.reach, plan)?;
            (picture, best) = (again, best.min(took));
        }
        let unbanded = |plan: &Plan| Plan {
            passes: plan.passes.iter().map(|pass| PlanPass { reach: None, aux_reach: None, ..pass.clone() }).collect(),
            ..plan.clone()
        };
        let banded = match plan {
            Some(plan) if plan.passes.iter().any(|pass| pass.reach.is_some()) => {
                Some(("its passes read with PlanPass::reach and PlanPass::aux_reach".to_string(), Some(unbanded(plan))))
            }
            None if !layout.maps_input => layout.reach.map(|reach| (format!("each row reads rows at most {reach} away"), None)),
            _ => None,
        };
        if let Some((declared, whole_plan)) = banded {
            let (whole, _) = render(None, whole_plan.as_ref())?;
            if let Some(at) = picture.pixels.iter().zip(&whole.pixels).position(|(banded, whole)| banded != whole) {
                let (x, y) = (at as u32 % picture.width, at as u32 / picture.width);
                let change = if whole_plan.is_some() {
                    "give each pass the real distance, or no reach"
                } else {
                    "return Layout::neighbourhood with the real distance from layout(), or Layout::whole_frame()"
                };
                return Err(format!("effect `{}` declares that {declared}, but rendering in bands changed pixel ({x}, {y}): {change}", self.effect));
            }
        }
        Ok((picture, best))
    }
}

fn placed(cropped: &[Pixel], area: Rect, size: [u32; 2]) -> Vec<Pixel> {
    let width = size[0] as usize;
    let mut whole = vec![[0.0; 4]; width * size[1] as usize];
    if let Some(row_width) = usize::try_from(area.width()).ok().filter(|&w| w > 0) {
        for (y, row) in (area.top as usize..).zip(cropped.chunks_exact(row_width)) {
            let at = y * width + area.left as usize;
            whole[at..at + row_width].copy_from_slice(row);
        }
    }
    whole
}

const PANEL_SIZE: [f32; 2] = [320.0, 480.0];

pub struct PanelTest<'a> {
    plugin: &'a TestPlugin,
    id: String,
    instance: Option<String>,
    retained: Retained,
    now: Duration,
    state: Vec<AppEvent>,
    calls: u64,
}

impl<'a> PanelTest<'a> {
    fn open(plugin: &'a TestPlugin, id: &str, instance: Option<String>) -> Result<PanelTest<'a>, String> {
        let retained = Retained::with_level(plugin.plugin.contributions().ui_level);
        let mut panel = PanelTest { plugin, id: id.to_string(), instance, retained, now: Duration::ZERO, state: Vec::new(), calls: 0 };
        panel.settle()?;
        Ok(panel)
    }

    fn finish(&mut self, input: UiInput) -> Result<(), String> {
        let subscribed: Vec<Topic> = self.state.iter().map(AppEvent::topic).filter(|topic| self.retained.subscribed(*topic)).collect();
        let input = UiInput { size: PANEL_SIZE, instance: self.instance.clone(), ..input };
        self.calls += 1;
        let call = Call::Core(CoreCall::Panel { panel: self.id.clone(), input });
        let reply: Result<PanelReply, String> =
            self.plugin.plugin.call(&call, None, crate::CallHost::Core(&mut TestHost::bare(self.plugin))).map_err(|e| e.to_string());
        let failed = reply.as_ref().err().cloned();
        self.retained.finish(reply, self.now);
        for event in self.state.iter().filter(|event| event.topic() != Topic::Edit && !subscribed.contains(&event.topic())) {
            self.retained.notify(event);
        }
        failed.map_or(Ok(()), Err)
    }

    fn settle(&mut self) -> Result<(), String> {
        while let Some(input) = self.retained.start(PANEL_SIZE, self.now) {
            self.finish(input)?;
        }
        Ok(())
    }

    fn push(&mut self, id: u64, kind: UiEventKind) -> Result<(), String> {
        self.retained.push(vec![UiEvent { id, kind }], "");
        self.settle()
    }

    fn shown(&self, name: &str) -> String {
        self.plugin.plugin.words().and_then(|words| words.text(name)).unwrap_or_else(|| name.to_string())
    }

    fn nth(&self, kind: &str, n: usize, id: impl Fn(&Widget) -> Option<u64>) -> Result<u64, String> {
        let mut found = Vec::new();
        walk(self.retained.widgets(), &mut |widget| found.extend(id(widget)));
        let shown = found.len();
        found.get(n).copied().ok_or_else(|| format!("panel `{}` shows {shown} {kind}s, so it has no {kind} {n}", self.id))
    }

    fn labelled_id(&self, label: &str, text_field: bool) -> Result<u64, String> {
        let label = self.shown(label);
        let mut found = None;
        walk(self.retained.widgets(), &mut |widget| {
            let wanted = !text_field || matches!(widget, Widget::TextEdit { .. } | Widget::TextArea { .. });
            if found.is_none()
                && wanted
                && let Some((id, text)) = labelled(widget)
                && text == label
            {
                found = Some(id);
            }
        });
        let what = if text_field { "text field with the hint" } else { "widget labelled" };
        found.ok_or_else(|| format!("panel `{}` shows no {what} `{label}`; it shows {:?}", self.id, self.texts()))
    }

    pub fn widgets(&self) -> &[Widget] {
        self.retained.widgets()
    }

    pub fn calls(&self) -> u64 {
        self.calls
    }

    pub fn error(&self) -> Option<&str> {
        self.retained.error()
    }

    pub fn texts(&self) -> Vec<String> {
        let mut out = Vec::new();
        walk(self.retained.widgets(), &mut |widget| out.extend(text_of(widget)));
        out
    }

    pub fn find(&self, label: &str) -> Option<&Widget> {
        let label = self.shown(label);
        let mut found = None;
        walk(self.retained.widgets(), &mut |widget| {
            if found.is_none() && text_of(widget).is_some_and(|text| text == label) {
                found = Some(widget);
            }
        });
        found
    }

    pub fn with_state(mut self, state: &[AppEvent]) -> Result<Self, String> {
        for event in state {
            self.state.retain(|known| known.topic() != event.topic());
            self.state.push(event.clone());
            self.retained.notify(event);
        }
        self.settle()?;
        Ok(self)
    }

    pub fn send(&mut self, label: &str, kind: UiEventKind) -> Result<(), String> {
        let id = self.labelled_id(label, false)?;
        self.push(id, kind)
    }

    pub fn input(&mut self, input: UiInput) -> Result<(), String> {
        self.finish(input)
    }

    pub fn click(&mut self, label: &str) -> Result<(), String> {
        self.send(label, UiEventKind::Click)
    }

    pub fn type_text(&mut self, hint: &str, text: &str) -> Result<(), String> {
        let id = self.labelled_id(hint, true)?;
        self.push(id, UiEventKind::Text(text.to_string()))
    }

    pub fn click_frame(&mut self, frame: usize) -> Result<(), String> {
        let id = self.nth("frame", frame, |widget| if let Widget::Frame { id, .. } = widget { Some(*id) } else { None })?;
        self.push(id, UiEventKind::Click)
    }

    pub fn pointer(&mut self, canvas: usize, at: [f32; 2], phase: PointerPhase) -> Result<(), String> {
        let id = self.nth("canvas", canvas, |widget| if let Widget::Canvas { id, .. } = widget { Some(*id) } else { None })?;
        self.push(id, UiEventKind::Pointer(Pointer::new(at, phase)))
    }

    pub fn drop_files(&mut self, target: usize, paths: &[&str]) -> Result<(), String> {
        let id = self.nth("drop target", target, |widget| if let Widget::DropTarget { id, .. } = widget { Some(*id) } else { None })?;
        self.push(id, UiEventKind::Drop(Dropped::Files { paths: paths.iter().map(|path| path.to_string()).collect() }))
    }

    pub fn held(&mut self, during: impl FnOnce(&mut Self) -> Result<(), String>) -> Result<(), String> {
        self.settle()?;
        self.retained.invalidate();
        let input = self.retained.start(PANEL_SIZE, self.now).ok_or_else(|| format!("panel `{}` already has a held call", self.id))?;
        let during = during(self);
        self.finish(input)?;
        during?;
        self.settle()
    }

    pub fn advance(&mut self, ms: u64) -> Result<(), String> {
        let until = self.now + Duration::from_millis(ms);
        while let Some(due) = self.retained.next_due().filter(|due| *due <= until) {
            self.now = self.now.max(due);
            self.settle()?;
        }
        self.now = until;
        self.settle()
    }

    pub fn app_event(&mut self, event: AppEvent) -> Result<(), String> {
        self.state.retain(|known| known.topic() != event.topic());
        self.retained.notify(&event);
        self.state.push(event);
        self.settle()
    }

    pub fn timer(&mut self, name: &str) -> Result<(), String> {
        self.finish(UiInput { timers: vec![name.to_string()], ..Default::default() })
    }

    pub fn redraw(&mut self) -> Result<(), String> {
        self.retained.invalidate();
        self.settle()
    }

    pub fn press(&mut self, chord: &str) -> Result<(), String> {
        let panels = &self.plugin.plugin.contributions().panels;
        let keys = panels.iter().find(|spec| spec.id == self.id).map(|spec| spec.keys.as_slice()).unwrap_or_default();
        if !keys.iter().any(|key| key.eq_ignore_ascii_case(chord)) {
            return Err(format!("panel `{}` does not take `{chord}`; it takes {keys:?}. Add the chord with .keys(&[..]) after .panel(..)", self.id));
        }
        self.retained.press(chord);
        self.settle()
    }

    pub fn panel_menu(&self) -> Vec<String> {
        let mut out = Vec::new();
        menu_texts(self.retained.menu(), &mut out);
        out
    }

    pub fn pick_panel_menu(&mut self, item: &str) -> Result<(), String> {
        let index = menu_index(self.retained.menu(), &self.shown(item), &mut 0)
            .ok_or_else(|| format!("the panel menu of `{}` has no item `{item}`; it has {:?}", self.id, self.panel_menu()))?;
        self.push(craft_plugin::PANEL_MENU, UiEventKind::Number(f64::from(index)))
    }

    pub fn pick(&mut self, menu: &str, item: &str) -> Result<(), String> {
        let (wanted, item_text) = (self.shown(menu), self.shown(item));
        let mut found = None;
        walk(self.retained.widgets(), &mut |widget| {
            if let Widget::Menu { id, text, items } = widget
                && found.is_none()
                && text.as_deref().unwrap_or_default() == wanted
            {
                found = Some((*id, menu_index(items, &item_text, &mut 0)));
            }
        });
        let shown = if menu.is_empty() { "a context menu".to_string() } else { format!("a menu `{menu}`") };
        match found {
            None => Err(format!("panel `{}` shows no {shown}", self.id)),
            Some((_, None)) => Err(format!("{shown} of panel `{}` has no item `{item}`", self.id)),
            Some((id, Some(index))) => self.push(id, UiEventKind::Number(f64::from(index))),
        }
    }

    fn nth_list(&self, list: usize) -> Result<(u64, u32, Vec<String>), String> {
        let mut lists = Vec::new();
        walk(self.retained.widgets(), &mut |widget| {
            if let Widget::List { id, first, items, .. } = widget {
                lists.push((*id, *first, items.iter().map(|item| item.cells.join("\t")).collect()));
            }
        });
        let shown = lists.len();
        lists.into_iter().nth(list).ok_or_else(|| format!("panel `{}` shows {shown} lists, so it has no list {list}", self.id))
    }

    pub fn rows(&self, list: usize) -> Result<(u32, Vec<String>), String> {
        self.nth_list(list).map(|(_, first, rows)| (first, rows))
    }

    pub fn list_event(&mut self, list: usize, event: ListEvent) -> Result<(), String> {
        let (id, ..) = self.nth_list(list)?;
        self.push(id, UiEventKind::List(event))
    }

    pub fn select(&mut self, list: usize, rows: &[u32]) -> Result<(), String> {
        self.list_event(list, ListEvent::Select(rows.to_vec()))
    }

    pub fn activate(&mut self, list: usize, row: u32) -> Result<(), String> {
        self.list_event(list, ListEvent::Activate(row))
    }
}

fn text_of(widget: &Widget) -> Option<String> {
    match widget {
        Widget::Label { text, .. } | Widget::Progress { text, .. } => Some(text.clone()),
        Widget::Text { spans } => Some(spans.iter().map(|span| span.text.as_str()).collect()),
        _ => labelled(widget).map(|(_, text)| text.to_string()),
    }
}

fn menu_index(items: &[craft_plugin::MenuItem], text: &str, next: &mut u32) -> Option<u32> {
    for item in items {
        let index = *next;
        *next += 1;
        if !item.separator && item.text == text {
            return Some(index);
        }
        if let Some(found) = menu_index(&item.items, text, next) {
            return Some(found);
        }
    }
    None
}

fn menu_texts(items: &[craft_plugin::MenuItem], out: &mut Vec<String>) {
    for item in items.iter().filter(|item| !item.separator) {
        out.push(item.text.clone());
        menu_texts(&item.items, out);
    }
}

fn labelled(widget: &Widget) -> Option<(u64, &str)> {
    match widget {
        Widget::Button { id, text, .. }
        | Widget::Checkbox { id, text, .. }
        | Widget::Slider { id, text, .. }
        | Widget::Number { id, text, .. }
        | Widget::Popup { id, text, .. }
        | Widget::Color { id, text, .. }
        | Widget::IconButton { id, text, .. }
        | Widget::Toggle { id, text, .. }
        | Widget::Radio { id, text, .. }
        | Widget::Curve { id, text, .. }
        | Widget::Gradient { id, text, .. }
        | Widget::Menu { id, text: Some(text), .. } => Some((*id, text)),
        Widget::TextEdit { id, hint, .. } | Widget::TextArea { id, hint, .. } => Some((*id, hint)),
        _ => None,
    }
}

pub struct Difference {
    pub differing: usize,
    pub largest: u8,
    pub first: Option<(u32, u32)>,
    pub image: Vec<u8>,
}

pub fn difference(expected: &[u8], actual: &[u8], width: u32, tolerance: u8) -> Difference {
    let mut out = Difference { differing: 0, largest: 0, first: None, image: Vec::with_capacity(expected.len()) };
    for (at, (want, got)) in expected.as_chunks::<4>().0.iter().zip(actual.as_chunks::<4>().0).enumerate() {
        let gap = want.iter().zip(got).map(|(a, b)| a.abs_diff(*b)).max().unwrap_or(0);
        out.largest = out.largest.max(gap);
        if gap > tolerance {
            out.differing += 1;
            out.first.get_or_insert((at as u32 % width.max(1), at as u32 / width.max(1)));
            out.image.extend_from_slice(&[255, 0, 0, 255]);
        } else {
            let grey = ((u16::from(want[0]) + u16::from(want[1]) + u16::from(want[2])) / 12) as u8;
            out.image.extend_from_slice(&[grey, grey, grey, 255]);
        }
    }
    out
}

#[track_caller]
pub fn assert_frame(name: &str, render: Render) {
    if let Err(message) = manifest_dir().and_then(|dir| check_frame(&dir, name, &render)) {
        panic!("{message}");
    }
}

pub fn updating_frames(value: Option<&std::ffi::OsStr>) -> bool {
    value.is_some_and(|value| value == "1")
}

fn plain_file(path: &Path) -> Result<(), String> {
    match std::fs::symlink_metadata(path) {
        Ok(found) if found.file_type().is_symlink() => Err(format!("{} is a link; stored frames must be plain files", path.display())),
        _ => Ok(()),
    }
}

pub fn check_frame(dir: &Path, name: &str, render: &Render) -> Result<(), String> {
    if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        return Err(format!("frame name `{name}` must be a plain name of letters, digits, `-` and `_`, such as `full`"));
    }
    let folder = dir.join("tests/frames");
    let expected_path = folder.join(format!("{name}.png"));
    let failures = dir.join("target/frames");
    let actual_path = failures.join(format!("{name}.actual.png"));
    let diff_path = failures.join(format!("{name}.diff.png"));
    for path in [&dir.join("tests"), &folder, &expected_path] {
        plain_file(path)?;
    }
    let actual = render.run().map_err(|e| format!("frame `{name}`: {e}"))?;
    let missing = !expected_path.is_file();
    if updating_frames(std::env::var_os("UPDATE_FRAMES").as_deref()) || (missing && std::env::var_os("CI").is_none()) {
        actual.save(&expected_path)?;
        let _ = std::fs::remove_file(&actual_path);
        let _ = std::fs::remove_file(&diff_path);
        eprintln!("stored frame `{name}` at {}; look at it and commit it", expected_path.display());
        return Ok(());
    }
    if missing {
        actual.save(&actual_path)?;
        return Err(format!(
            "no stored frame {}; the rendered frame is at {}. Run with UPDATE_FRAMES=1 to store it",
            expected_path.display(),
            actual_path.display()
        ));
    }
    let expected = image::open(&expected_path).map_err(|e| format!("{}: {e}", expected_path.display()))?.to_rgba8();
    if [expected.width(), expected.height()] != [actual.width, actual.height] {
        actual.save(&actual_path)?;
        return Err(format!(
            "frame `{name}` is {}x{} but {} is {}x{}; the new frame is at {}. If the new size is right, run with UPDATE_FRAMES=1",
            actual.width,
            actual.height,
            expected_path.display(),
            expected.width(),
            expected.height(),
            actual_path.display()
        ));
    }
    let found = difference(&expected, &actual.rgba8(), actual.width, render.tolerance);
    if found.differing == 0 {
        let _ = std::fs::remove_file(&actual_path);
        let _ = std::fs::remove_file(&diff_path);
        return Ok(());
    }
    actual.save(&actual_path)?;
    image::save_buffer(&diff_path, &found.image, actual.width, actual.height, image::ColorType::Rgba8).map_err(|e| e.to_string())?;
    let (x, y) = found.first.unwrap_or_default();
    Err(format!(
        "frame `{name}` differs from the stored frame: {} of {} pixels are off by more than {}/255 (largest {}/255, first at ({x}, {y}))\n  \
         expected:   {}\n  actual:     {}\n  difference: {} (red marks the pixels that differ)\n\
         If the new frame is right, run again with UPDATE_FRAMES=1.",
        found.differing,
        actual.pixels.len(),
        render.tolerance,
        found.largest,
        expected_path.display(),
        actual_path.display(),
        diff_path.display()
    ))
}

fn any_effect() -> &'static craft_plugin::EffectSpec {
    static ANY: std::sync::LazyLock<craft_plugin::EffectSpec> = std::sync::LazyLock::new(|| {
        use craft_plugin::{Channel, Read};
        let channels = [Channel::Depth, Channel::Normal, Channel::Uv, Channel::ObjectId, Channel::MaterialId, Channel::Coverage, Channel::Background];
        craft_plugin::EffectSpec::default()
            .reads([Read::OtherFrames, Read::Scene, Read::Masks, Read::ParamHistory])
            .reads(channels.into_iter().map(Read::Aux))
    });
    &ANY
}
