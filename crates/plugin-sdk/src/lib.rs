pub mod abi;
mod curve;
mod effect;
mod gradient;
pub mod host;
mod kernels;
mod manifest;
pub mod math;
mod plugin;
mod saved;
pub mod typed;
mod ui;
mod viewer;
mod wire;
mod words;

pub use curve::{Curve, MAX_CURVE_POINTS, default_curves_text};
pub use effect::{Aux, Cx, Effect, Frame, Image, Pass, Press, Rows};
pub use gradient::{Gradient, MAX_GRADIENT_STOPS};
pub use kernels::*;
pub use manifest::{API, ContributedPreset, Contributes, Entry, MANIFEST_FILE, Manifest, ManifestError, Permission, RunMode, native_target};
pub use plugin::{Error, Plugin, Result, Task};
pub use saved::{ItemKind, MissingPolicy, PluginRef, Saved};
pub use typed::{FromParam, LayerParam};
pub use ui::{Canvas, ListOptions, Menu, Panel, Picked, Selection, Ui};
pub use viewer::{Bind, Cursor, Handle, Mark, Overlay, Pen, Space, Tool, ToolEvent, ToolEventKind, ToolSpec};
pub use wire::*;
pub use words::{ARG, Words, tr};

pub mod prelude {
    pub use crate::host;
    pub use crate::{
        AppEvent, AudioRequest, Aux, Axis, Bind, Blend, BlendMode, BlurShape, Camera, Canvas, Channel, Context, Cull, Cursor, Curve, Cx, Dab, Drag,
        Dropped, Effect, EffectSpec, Encoding, Error, FileErrorKind, Filter, Form, Frame, FrameRequest, Gap, Gradient, Handle, HostKernel, Image, Is,
        Item, Key, LayerParam, LayerPlacement, Layout, Light, LightKind, LogLevel, Mark, MaskPath, Measure, Menu, Modifiers, Negatives, Overlay,
        Paint, Panel, PanelPlace, PanelSize, Param, Pass, Pen, PickFile, Picked, Pixel, Place, Plan, PlanData, PlanImage, PlanPass, Plugin, Pointer,
        PointerPhase, Press, Rect, Result, Root, Rows, Scene, Space, Taps, Task, TaskState, TaskStatus, TextStyle, Tool, ToolEvent, ToolEventKind,
        Topic, Ui, Value,
    };
    pub use crate::{log, params};
    pub use serde_json::{self, json};
}

#[macro_export]
macro_rules! log {
    (error, $($message:tt)+) => {
        $crate::host::log($crate::LogLevel::Error, ::std::format_args!("{}:{}: {}", ::std::file!(), ::std::line!(), ::std::format_args!($($message)+)))
    };
    (warn, $($message:tt)+) => {
        $crate::host::log($crate::LogLevel::Warn, ::std::format_args!("{}:{}: {}", ::std::file!(), ::std::line!(), ::std::format_args!($($message)+)))
    };
    (info, $($message:tt)+) => {
        $crate::host::log($crate::LogLevel::Info, ::std::format_args!("{}:{}: {}", ::std::file!(), ::std::line!(), ::std::format_args!($($message)+)))
    };
    ($($message:tt)+) => {
        $crate::log!(info, $($message)+)
    };
}

/// Exports the plugin `make` builds. A native build also declares that the app may call it from several threads
/// at once, which the SDK's `Send + Sync` plugin allows. `export!(make, serial)` leaves that declaration out, for a
/// library around code that is not safe to enter twice at once: the app then makes one call at a time, as it does
/// for every library built before the declaration existed.
#[macro_export]
macro_rules! export {
    ($make:expr, serial) => {
        static CRAFT_PLUGIN: std::sync::OnceLock<$crate::Plugin> = std::sync::OnceLock::new();

        #[unsafe(no_mangle)]
        pub extern "C" fn craft_plugin_abi() -> u32 {
            $crate::ABI
        }

        #[unsafe(no_mangle)]
        pub extern "C" fn craft_plugin_alloc(len: usize) -> *mut u8 {
            $crate::abi::alloc_bytes(len)
        }

        /// # Safety
        /// `ptr` and `len` must come from `craft_plugin_alloc`.
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn craft_plugin_free(ptr: *mut u8, len: usize) {
            unsafe { $crate::abi::free_bytes(ptr, len) }
        }

        /// # Safety
        /// The pointers must describe live buffers of the given lengths; `out` must be writable.
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn craft_plugin_call(
            ctx: usize,
            request: *const u8,
            request_len: usize,
            pixels: *mut u8,
            pixels_len: usize,
            out: *mut [usize; 2],
        ) {
            let plugin = || CRAFT_PLUGIN.get_or_init($make);
            unsafe { $crate::abi::entry(plugin, ctx, request, request_len, pixels, pixels_len, out) }
        }

        #[cfg(not(target_family = "wasm"))]
        #[unsafe(no_mangle)]
        pub extern "C" fn craft_plugin_init(host: $crate::abi::HostFn) {
            $crate::abi::set_host(host)
        }
    };
    ($make:expr) => {
        $crate::export!($make, serial);

        #[cfg(not(target_family = "wasm"))]
        #[unsafe(no_mangle)]
        pub extern "C" fn craft_plugin_concurrent() -> u32 {
            1
        }
    };
}
