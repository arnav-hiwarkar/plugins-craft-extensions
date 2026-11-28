use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use craft_plugin::doc_core::{DocEdit, DocInfo, DocMade, DocRead, NodeRef, Schema};
use std::collections::BTreeMap;
use std::hash::{DefaultHasher, Hash, Hasher};

use craft_plugin::{
    AudioRequest, Channel, EffectSpec, Form, FrameRequest, LayerPlacement, MaskPath, ParamsAt, Permission, PickFile, Pixel, Place, RasterCx, Read,
    Scene,
};
use serde_json::Value;

pub const MAX_FRAME_SCALE: f64 = 4.0;

pub fn check_frame(request: &FrameRequest) -> Result<(), String> {
    if !(request.scale > 0.0 && request.scale <= MAX_FRAME_SCALE) || !request.time.is_finite() {
        return Err(format!("a frame needs a scale above 0 and at most {MAX_FRAME_SCALE}, and a finite time"));
    }
    if request.source && request.layer.is_none() {
        return Err("a source frame names its layer".into());
    }
    if request.ids && !request.layer.as_ref().is_none_or(|name| name.parse::<u64>().is_ok()) {
        return Err("a frame asked for by ids names its layer by number".into());
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    Interactive,
    Render,
    Task,
}

pub struct Samples {
    pub channels: u32,
    pub rate: u32,
    pub samples: Vec<f32>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Access {
    Free,
    Needs(Vec<Permission>),
    Refused(String),
}

pub struct Pixels {
    pub width: u32,
    pub height: u32,
    pub data: Vec<Pixel>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct AuxPlanes {
    pub width: u32,
    pub height: u32,
    pub planes: Vec<(Channel, Vec<f32>)>,
}

/// How the app answers a host call that may need a window: now, later on a ticket, or not at all.
#[derive(Debug, Clone, PartialEq)]
pub enum Answer<T> {
    Now(T),
    Later(Ticket),
    Refused(String),
}

impl<T> From<Result<T, String>> for Answer<T> {
    fn from(result: Result<T, String>) -> Self {
        match result {
            Ok(value) => Answer::Now(value),
            Err(why) => Answer::Refused(why),
        }
    }
}

/// A host call the app answers later through [`crate::lifecycle::Lifecycle::answer`]. Numbered per lifecycle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Ticket(pub u64);

/// What every app answers: commands, notices, dialogs, panels, the clipboard, plugin data and the call-off flags.
pub trait CoreHost {
    fn access(&self, command: &str, params: &Value) -> Access;
    fn command(&mut self, id: &str, params: Value) -> Answer<Value>;
    fn notify(&mut self, message: &str);
    fn pick_file(&mut self, request: &PickFile) -> Answer<Option<PathBuf>>;
    fn form(&mut self, form: &Form) -> Answer<Option<BTreeMap<String, craft_plugin::Value>>>;
    fn command_state(&mut self, command: &str, enabled: bool, checked: Option<bool>) -> Result<(), String>;
    fn panel(&mut self, panel: &str, instance: Option<&str>, open: bool) -> Result<(), String>;
    fn project_closed(&self) -> Option<Arc<AtomicBool>>;
    fn cancel(&self) -> Option<Arc<AtomicBool>>;
    fn clipboard(&mut self) -> Result<String, String>;
    fn set_clipboard(&mut self, text: &str) -> Result<(), String>;
    fn data(&mut self, plugin: &str, place: Place, key: &str) -> Result<Option<Vec<u8>>, String>;
    fn set_data(&mut self, plugin: &str, place: Place, key: &str, value: Option<Vec<u8>>) -> Result<(), String>;
    /// A number that changes whenever the document changes, so the kit can tell a read-only call that wrote.
    fn revision(&self) -> u64;
}

/// The document profile, over the document protocol. The kit checks every read and edit against [`DocHost::schema`]
/// before the app sees it.
pub trait DocHost {
    fn schema(&self) -> &Schema;
    /// The kind of a node of the open document, or `None` when it is not in it.
    fn kind_of(&self, node: NodeRef) -> Option<String>;
    /// Answers each read in order. The kit has checked the plugin may read the document.
    fn read(&mut self, reads: &[DocRead]) -> Result<Vec<DocInfo>, String>;
    /// Applies every step as one undo step named `edit.label`, or none of them, and says what each step made.
    /// The kit has checked permissions, each nested command's access, and that every `{"made": n}` names an earlier step of the right kind.
    fn edit(&mut self, edit: &DocEdit) -> Result<Vec<DocMade>, String>;
}

/// The raster profile, for one render of one effect at the current time.
pub trait RasterHost {
    fn effect(&self) -> &EffectSpec;
    fn layer(&mut self, param: &str) -> Option<Pixels>;
    /// The bytes of the file the file param `param` names, found again by its digest when it moved. The kit has
    /// checked the effect declared `Read::File` of `param`.
    fn file(&mut self, param: &str) -> Result<Vec<u8>, String>;
    fn masks(&mut self) -> Vec<MaskPath>;
    fn mask_coverage(&mut self, mask: Option<u32>, rows: Option<[u32; 2]>, size: Option<[u32; 2]>) -> Result<Option<crate::Coverage>, String>;
    fn aux(&mut self, channels: &[Channel], rows: Option<[u32; 2]>, size: Option<[u32; 2]>) -> Result<Option<AuxPlanes>, String>;
    /// What the app already tracks about `read` (a revision, a digest), so a change to it changes the cache key.
    fn read_key(&mut self, read: &Read) -> u64;
    fn finish(&mut self, written: &mut [Pixel]);
    /// Whether `finish` may change pixels outside the rows a band reported drawing; a host whose `finish` does nothing returns false.
    fn finish_writes(&self) -> bool;
}

/// The key a frame of `spec` rendered with `cx` is cached under: the effect, its version and context, and what the app
/// says about each declared read, so a change to anything the effect reads changes the key.
pub fn cache_key(spec: &EffectSpec, cx: &RasterCx, host: &mut dyn RasterHost) -> u64 {
    let mut hasher = DefaultHasher::new();
    spec.id.hash(&mut hasher);
    spec.version.hash(&mut hasher);
    serde_json::to_vec(cx).unwrap_or_default().hash(&mut hasher);
    for read in &spec.reads {
        read.hash(&mut hasher);
        host.read_key(read).hash(&mut hasher);
    }
    hasher.finish()
}

/// The time-reads profile: other layers, frames and parameters at other times, and audio.
pub trait TimeReadsHost {
    fn layer_at(&mut self, param: &str, comp_time: f64) -> Option<Pixels>;
    fn source(&mut self, layer_time: f64) -> Option<Pixels>;
    fn params_at(&mut self, layer_time: f64) -> Option<ParamsAt>;
    fn frame(&mut self, request: &FrameRequest) -> Result<Pixels, String>;
    fn audio(&mut self, request: &AudioRequest) -> Result<Samples, String>;
}

/// The scene profile: cameras, lights and layer placements.
pub trait SceneHost {
    fn scene(&mut self) -> Option<Scene>;
    fn scene_at(&mut self, comp_time: f64) -> Option<Scene>;
    fn placement(&mut self, param: &str, comp_time: Option<f64>) -> Option<LayerPlacement>;
}

/// The host a core call (panel, command, task, tool, migration, hook) is served with.
pub trait CoreCallHost: CoreHost {
    fn doc(&mut self) -> Option<&mut dyn DocHost>;
    /// Frames and audio a panel, command or task reads; renders read other times through [`RasterCallHost::time`].
    fn time(&mut self) -> Option<&mut dyn TimeReadsHost>;
}

/// The host a raster call (layout, render, pass, overlay, drag, button) is served with.
pub trait RasterCallHost: CoreHost + RasterHost {
    fn time(&mut self) -> Option<&mut dyn TimeReadsHost>;
    fn scene(&mut self) -> Option<&mut dyn SceneHost>;
}

/// A host for a run with no window and no app: dialogs, panels and the clipboard are refused, commands too.
#[derive(Debug, Clone, Copy, Default)]
pub struct Headless;

const NO_WINDOW: &str = "this run has no window";

impl CoreHost for Headless {
    fn access(&self, _command: &str, _params: &Value) -> Access {
        Access::Refused("commands are not available here".into())
    }

    fn command(&mut self, _id: &str, _params: Value) -> Answer<Value> {
        Answer::Refused("commands are not available here".into())
    }

    fn notify(&mut self, _message: &str) {}

    fn pick_file(&mut self, _request: &PickFile) -> Answer<Option<PathBuf>> {
        Answer::Refused(NO_WINDOW.into())
    }

    fn form(&mut self, _form: &Form) -> Answer<Option<BTreeMap<String, craft_plugin::Value>>> {
        Answer::Refused(NO_WINDOW.into())
    }

    fn command_state(&mut self, _command: &str, _enabled: bool, _checked: Option<bool>) -> Result<(), String> {
        Err(NO_WINDOW.into())
    }

    fn panel(&mut self, _panel: &str, _instance: Option<&str>, _open: bool) -> Result<(), String> {
        Err(NO_WINDOW.into())
    }

    fn project_closed(&self) -> Option<Arc<AtomicBool>> {
        None
    }

    fn cancel(&self) -> Option<Arc<AtomicBool>> {
        None
    }

    fn clipboard(&mut self) -> Result<String, String> {
        Err(NO_WINDOW.into())
    }

    fn set_clipboard(&mut self, _text: &str) -> Result<(), String> {
        Err(NO_WINDOW.into())
    }

    fn data(&mut self, _plugin: &str, _place: Place, _key: &str) -> Result<Option<Vec<u8>>, String> {
        Err("this run keeps no plugin data".into())
    }

    fn set_data(&mut self, _plugin: &str, _place: Place, _key: &str, _value: Option<Vec<u8>>) -> Result<(), String> {
        Err("this run keeps no plugin data".into())
    }

    fn revision(&self) -> u64 {
        0
    }
}

impl CoreCallHost for Headless {
    fn doc(&mut self) -> Option<&mut dyn DocHost> {
        None
    }

    fn time(&mut self) -> Option<&mut dyn TimeReadsHost> {
        None
    }
}

/// The host one call is served with: a core call gets a [`CoreCallHost`], a raster call a [`RasterCallHost`].
pub enum CallHost<'a> {
    Core(&'a mut dyn CoreCallHost),
    Raster(&'a mut dyn RasterCallHost),
}

pub(crate) const APP_ERROR: &str = "app error";

impl CallHost<'_> {
    pub(crate) fn reborrow(&mut self) -> CallHost<'_> {
        match self {
            CallHost::Core(host) => CallHost::Core(&mut **host),
            CallHost::Raster(host) => CallHost::Raster(&mut **host),
        }
    }

    pub(crate) fn core(&mut self) -> &mut dyn CoreHost {
        match self {
            CallHost::Core(host) => &mut **host,
            CallHost::Raster(host) => &mut **host,
        }
    }

    pub(crate) fn core_ref(&self) -> &dyn CoreHost {
        match self {
            CallHost::Core(host) => &**host,
            CallHost::Raster(host) => &**host,
        }
    }

    pub(crate) fn effect(&self) -> Option<&EffectSpec> {
        match self {
            CallHost::Core(_) => None,
            CallHost::Raster(host) => Some(host.effect()),
        }
    }

    pub(crate) fn raster(&mut self) -> Result<&mut dyn RasterHost, String> {
        match self {
            CallHost::Core(_) => Err("only a rendering effect reads its layer, masks and aux".into()),
            CallHost::Raster(host) => Ok(&mut **host),
        }
    }

    pub(crate) fn doc(&mut self) -> Result<&mut dyn DocHost, String> {
        match self {
            CallHost::Core(host) => host.doc().ok_or_else(|| "this app has no document API".into()),
            CallHost::Raster(_) => Err("an effect cannot read or edit the document while it renders; do it from a command, panel or task".into()),
        }
    }

    pub(crate) fn time(&mut self) -> Result<&mut dyn TimeReadsHost, String> {
        let time = match self {
            CallHost::Core(host) => host.time(),
            CallHost::Raster(host) => host.time(),
        };
        time.ok_or_else(|| APP_ERROR.into())
    }

    pub(crate) fn scene(&mut self) -> Result<&mut dyn SceneHost, String> {
        match self {
            CallHost::Core(_) => Err("only a rendering effect reads the scene".into()),
            CallHost::Raster(host) => host.scene().ok_or_else(|| APP_ERROR.into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use craft_plugin::{Channel, EffectSpec, MaskPath, Pixel, RasterCx, Read};

    use super::{AuxPlanes, Pixels, RasterHost, cache_key};

    struct Revisions {
        spec: EffectSpec,
        masks: u64,
    }

    impl RasterHost for Revisions {
        fn effect(&self) -> &EffectSpec {
            &self.spec
        }

        fn layer(&mut self, _param: &str) -> Option<Pixels> {
            None
        }

        fn file(&mut self, _param: &str) -> Result<Vec<u8>, String> {
            Err("no file here".into())
        }

        fn masks(&mut self) -> Vec<MaskPath> {
            Vec::new()
        }

        fn mask_coverage(&mut self, _mask: Option<u32>, _rows: Option<[u32; 2]>, _size: Option<[u32; 2]>) -> Result<Option<crate::Coverage>, String> {
            Ok(None)
        }

        fn aux(&mut self, _channels: &[Channel], _rows: Option<[u32; 2]>, _size: Option<[u32; 2]>) -> Result<Option<AuxPlanes>, String> {
            Ok(None)
        }

        fn read_key(&mut self, read: &Read) -> u64 {
            if *read == Read::Masks { self.masks } else { 0 }
        }

        fn finish(&mut self, _written: &mut [Pixel]) {}

        fn finish_writes(&self) -> bool {
            false
        }
    }

    #[test]
    fn a_declared_read_changes_the_cache_key() {
        let cx = RasterCx { size: [4, 4], scale: 1.0, ..Default::default() };
        let key = |spec: &EffectSpec, masks: u64| {
            let mut host = Revisions { spec: spec.clone(), masks };
            cache_key(spec, &cx, &mut host)
        };
        let reading = EffectSpec::new("cut", "Cut", "Test").reads_masks();
        assert_eq!(key(&reading, 1), key(&reading, 1));
        assert_ne!(key(&reading, 1), key(&reading, 2), "a new mask revision is a new key for an effect that reads masks");
        let plain = EffectSpec::new("cut", "Cut", "Test");
        assert_eq!(key(&plain, 1), key(&plain, 2), "an undeclared read changes nothing");
        assert_ne!(key(&plain, 1), key(&EffectSpec { version: 2, ..plain.clone() }, 1));
        let wider = RasterCx { size: [8, 4], ..cx.clone() };
        let mut host = Revisions { spec: plain.clone(), masks: 1 };
        assert_ne!(cache_key(&plain, &wider, &mut host), key(&plain, 1));
    }
}
