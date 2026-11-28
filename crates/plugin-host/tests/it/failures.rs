use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use craft_plugin::{Cx, Effect, EffectSpec, Frame, Layout, Pixel, RasterCx, host};
use craft_plugin_host::{Access, Host, Limits, Plugin, PluginError};
use serde_json::json;

#[derive(Clone, Default)]
struct Stage {
    runs: Arc<AtomicUsize>,
    called_off: Arc<AtomicBool>,
}

impl Stage {
    fn runs(&self) -> usize {
        self.runs.load(Ordering::Relaxed)
    }
}

impl Host for Stage {
    fn access(&self, _command: &str, _params: &serde_json::Value) -> Access {
        Access::Free
    }

    fn command(&mut self, _id: &str, _params: serde_json::Value) -> Result<serde_json::Value, String> {
        self.runs.fetch_add(1, Ordering::Relaxed);
        Ok(serde_json::Value::Null)
    }

    fn cancel(&self) -> Option<Arc<AtomicBool>> {
        Some(self.called_off.clone())
    }
}

struct Dark;

impl Effect for Dark {
    fn spec(&self) -> EffectSpec {
        EffectSpec::new("dark", "Dark", "Test")
    }

    fn layout(&self, _cx: &Cx) -> Layout {
        Layout::pointwise()
    }

    fn render(&self, cx: &Cx, frame: &mut Frame) -> craft_plugin::Result<()> {
        host::command("ran", json!(null))?;
        if cx.time.unwrap_or_default().time < 1.0 {
            return Err("nothing to draw before the first second".into());
        }
        frame.pixels[0] = [1.0; 4];
        Ok(())
    }
}

fn load() -> (tempfile::TempDir, Plugin) {
    let dir = tempfile::tempdir().unwrap();
    let manifest =
        serde_json::from_value(json!({"id": "test.failures", "name": "Failures", "version": "1.0.0", "api": 3, "entry": {"wasm": "dark.wasm"}}))
            .unwrap();
    let plugin =
        Plugin::in_process(manifest, craft_plugin::Plugin::new().effect(Dark), dir.path().into(), dir.path().join("data"), Limits::default())
            .unwrap();
    (dir, plugin)
}

fn render(plugin: &Plugin, host: &Stage, time: f64, instance: u64, input: f32) -> Result<Vec<Pixel>, PluginError> {
    let cx = RasterCx { size: [1, 1], scale: 1.0, time: Some(craft_plugin::TimeCx { time, ..Default::default() }), instance, ..Default::default() };
    let mut pixels = vec![[input; 4]];
    plugin.render("dark", &cx, &Layout::pointwise(), None, &mut pixels, || host.clone()).map(|_| pixels)
}

#[test]
fn a_failed_render_is_not_retried_until_its_inputs_change() {
    let (_dir, plugin) = load();
    let host = Stage::default();

    let first = render(&plugin, &host, 0.0, 1, 0.0).unwrap_err();
    let once = host.runs();
    assert!(once > 0);
    assert_eq!(render(&plugin, &host, 0.0, 1, 0.0).unwrap_err(), first);
    assert_eq!(host.runs(), once, "the same render is answered without the plugin");

    render(&plugin, &host, 0.0, 1, 0.5).unwrap_err();
    let other_pixels = host.runs();
    assert!(other_pixels > once);
    render(&plugin, &host, 0.5, 1, 0.5).unwrap_err();
    let other_time = host.runs();
    assert!(other_time > other_pixels);
    render(&plugin, &host, 0.5, 2, 0.5).unwrap_err();
    let other_instance = host.runs();
    assert!(other_instance > other_time);
    render(&plugin, &host, 0.5, 1, 0.5).unwrap_err();
    assert_eq!(host.runs(), other_instance, "another instance's failure does not make this one run again");

    assert_eq!(render(&plugin, &host, 2.0, 1, 0.5).unwrap(), [[1.0; 4]]);
    render(&plugin, &host, 0.5, 1, 0.5).unwrap_err();
    assert!(host.runs() > other_instance + 1, "a good render forgets the failure");
}

#[test]
fn a_failing_render_shows_its_error_on_the_effect() {
    let (_dir, plugin) = load();
    let host = Stage::default();
    assert_eq!(plugin.render_error("dark", 7), None);

    let error = render(&plugin, &host, 0.0, 7, 0.0).unwrap_err();
    assert!(error.to_string().contains("before the first second"), "{error}");
    assert_eq!(plugin.render_error("dark", 7), Some(error.to_string()));
    assert_eq!(plugin.render_error("dark", 8), None, "another instance of the effect has none");

    render(&plugin, &host, 2.0, 7, 0.0).unwrap();
    assert_eq!(plugin.render_error("dark", 7), None, "a good render clears it");

    let stopped = Stage::default();
    stopped.called_off.store(true, Ordering::Relaxed);
    assert_eq!(render(&plugin, &stopped, 0.0, 7, 0.0), Err(PluginError::Cancelled));
    assert_eq!(plugin.render_error("dark", 7), None, "a render the app called off is not an error");
}
