mod app;
#[cfg(not(target_family = "wasm"))]
mod cache;
pub mod data;
pub mod doc_check;
mod files;
pub mod forward;
mod host;
mod idle;
mod images;
mod journal;
pub mod kernels;
#[cfg(not(target_family = "wasm"))]
pub mod lifecycle;
mod locale;
mod mask;
mod measure;
mod panel;
mod plugin;
mod tickets;
use craft_ext_store as registry;
#[cfg(not(target_family = "wasm"))]
mod runtime;
#[cfg(target_family = "wasm")]
#[path = "unavailable.rs"]
mod runtime;
#[cfg(all(feature = "testing", not(target_family = "wasm")))]
pub mod testing;

pub use app::{Offer, ParamValues, RasterRegistry, admit};
pub use craft_ext_store::package::{
    EXTENSION as PACKAGE_EXTENSION, MAX_ENTRIES as PACKAGE_MAX_ENTRIES, MAX_UNPACKED_BYTES as PACKAGE_MAX_BYTES, PackageError, unpack,
};
pub use craft_ext_store::presets::{Preset, PresetError, Presets};
pub use craft_ext_store::{App, Approved, ApprovedBundle, Bundle, BundleError, Consent, Refusal, Registry, Roots, install_root};
pub use craft_plugin::{
    AppCap, AudioRequest, Blend, Call, Camera, Channel, CommandSpec, ContributedPreset, Contributions, ControlsReply, Cull, Draw, EffectSpec, Entry,
    Focus, Form, FrameDesc, FrameRequest, Gradient, HookKind, HookReply, ItemKind, LayerPlacement, Layout, Light, LightKind, Manifest, MaskPath,
    MissingPolicy, PanelReply, PanelSpec, Param, ParamKind, ParamsAt, Permission, PickFile, Pixel, Place, Plan, PlanData, PlanImage, PlanPass,
    PluginRef, RasterCx, Read, Rect, RunMode, Saved, Scene, TaskSpec, TaskState, TaskStatus, UiEvent, UiEventKind, UiInput, Value, Widget,
    applied_padding, default_curves_text,
};
pub use files::file_ref;
pub use host::{
    Access, Answer, AuxPlanes, CallHost, CoreCallHost, CoreHost, DocHost, Headless, MAX_FRAME_SCALE, Origin, Pixels, RasterCallHost, RasterHost,
    Samples, SceneHost, Ticket, TimeReadsHost, cache_key, check_frame,
};
pub use images::{MAX_IMAGE_SIDE, PluginImage};
pub use journal::{LogLine, LogPage};
pub use locale::set_locale;
pub use mask::{Coverage, combine as combine_masks};
pub use measure::Counters;
pub use panel::{MAX_BACKLOG, Retained};
#[doc(hidden)]
pub use plugin::pooled_generator_buffers;
pub use plugin::{Limits, Memo, Plugin, PluginError, validate};
pub use tickets::Tickets;

pub mod ui {
    pub use craft_plugin::{
        AppEvent, Axis, Column, ColumnWidth, CommandSpec, Context, ControlsReply, Drag, Dropped, FrameRequest, Gap, ICONS, Item, Key, ListEdit,
        ListEvent, MenuItem, Modifiers, PANEL_MENU, Paint, PanelPlace, PanelReply, PanelSize, PanelSpec, Pointer, PointerPhase, Root, Shape, Span,
        TextStyle, Topic, UI_LEVEL, UiEvent, UiEventKind, UiInput, View, Widget,
    };
}

pub mod viewer {
    pub use craft_plugin::{Bind, Cursor, Handle, Mark, Overlay, Pen, Space, ToolEvent, ToolEventKind, ToolSpec};
}
