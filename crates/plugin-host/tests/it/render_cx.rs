use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use craft_plugin::{Cx, Effect, EffectSpec, Frame, Layout, ParamsAt, PixelAspect, RenderCx, WorkingSpace, host};
use craft_plugin_host::{Access, Host, Limits, Plugin};
use serde_json::json;

#[derive(Clone, Default)]
struct Stage {
    comp_time: Option<f64>,
    cancel: Arc<AtomicBool>,
}

impl Host for Stage {
    fn access(&self, _command: &str, _params: &serde_json::Value) -> Access {
        Access::Free
    }

    fn command(&mut self, id: &str, _params: serde_json::Value) -> Result<serde_json::Value, String> {
        if id == "call-off" {
            self.cancel.store(true, Ordering::Relaxed);
        }
        Ok(serde_json::Value::Null)
    }

    fn params_at(&mut self, layer_time: f64) -> Option<ParamsAt> {
        Some(ParamsAt { comp_time: self.comp_time.map(|per_second| layer_time * per_second), ..ParamsAt::default() })
    }

    fn cancel(&self) -> Option<Arc<AtomicBool>> {
        Some(self.cancel.clone())
    }
}

struct Later;

impl Effect for Later {
    fn spec(&self) -> EffectSpec {
        EffectSpec::new("later", "Later", "Test")
    }

    fn layout(&self, _cx: &Cx) -> Layout {
        Layout::pointwise()
    }

    fn render(&self, cx: &Cx, frame: &mut Frame) -> craft_plugin::Result<()> {
        let later = cx.at(cx.time + 1.0).ok_or("no parameters a second later")?;
        frame.pixels[0] = [cx.comp_time as f32, later.comp_time as f32, 0.0, 1.0];
        Ok(())
    }
}

static SEEN: Mutex<Vec<bool>> = Mutex::new(Vec::new());

struct Long;

impl Effect for Long {
    fn spec(&self) -> EffectSpec {
        EffectSpec::new("long", "Long", "Test")
    }

    fn layout(&self, _cx: &Cx) -> Layout {
        Layout::pointwise()
    }

    fn render(&self, cx: &Cx, _frame: &mut Frame) -> craft_plugin::Result<()> {
        let before = cx.cancelled();
        host::command("call-off", json!(null))?;
        let after = cx.cancelled();
        SEEN.lock().map_err(|_| "poisoned")?.extend([before, after]);
        Ok(())
    }
}

fn load(plugin: craft_plugin::Plugin) -> (tempfile::TempDir, Plugin) {
    let dir = tempfile::tempdir().unwrap();
    let manifest =
        serde_json::from_value(json!({"id": "test.render-cx", "name": "Render Cx", "version": "1.0.0", "api": 2, "entry": {"wasm": "cx.wasm"}}))
            .unwrap();
    let plugin = Plugin::in_process(manifest, plugin, dir.path().into(), dir.path().join("data"), Limits::default()).unwrap();
    (dir, plugin)
}

fn comp_times(plugin: &Plugin, host: Stage) -> [f32; 2] {
    let cx = RenderCx { size: [1, 1], scale: 1.0, time: 3.0, comp_time: 10.0, ..Default::default() };
    let mut pixels = vec![[0.0; 4]];
    plugin.render("later", &cx, &Layout::pointwise(), None, &mut pixels, || host.clone()).unwrap();
    [pixels[0][0], pixels[0][1]]
}

#[test]
fn cx_at_uses_the_hosts_comp_time_when_given() {
    let (_dir, plugin) = load(craft_plugin::Plugin::new().effect(Later));
    let [now, stretched] = comp_times(&plugin, Stage { comp_time: Some(2.0), ..Stage::default() });
    assert_eq!(stretched, 8.0);
    let [_, unstretched] = comp_times(&plugin, Stage::default());
    assert_eq!(unstretched, now + 1.0);
}

#[test]
fn cancelled_turns_true_after_the_host_cancels() {
    let (_dir, plugin) = load(craft_plugin::Plugin::new().effect(Long));
    let cx = RenderCx { size: [1, 1], scale: 1.0, ..Default::default() };
    let host = Stage::default();
    let _ = plugin.render("long", &cx, &Layout::pointwise(), None, &mut vec![[0.0; 4]], || host.clone());
    assert_eq!(*SEEN.lock().unwrap(), [false, true]);
}

#[test]
fn an_old_host_without_the_new_fields_reads_defaults() {
    let old = json!({"params": {}, "time": 1.0, "comp_time": 1.0, "frame_rate": 24.0, "scale": 1.0, "layer_size": [4.0, 4.0], "offset": [0.0, 0.0], "size": [4, 4], "instance": 1});
    let cx: RenderCx = serde_json::from_value(old.clone()).unwrap();
    assert_eq!(
        (cx.seed, cx.pixel_aspect, cx.working_space, cx.shutter, cx.span, cx.comp_duration, cx.adjustment),
        (0, PixelAspect(1.0), None, None, None, 0.0, false)
    );
    assert_eq!(RenderCx::default().pixel_aspect, PixelAspect(1.0));

    let mut newer = old;
    newer["working_space"] = json!("a-space-from-a-later-app");
    assert_eq!(serde_json::from_value::<RenderCx>(newer.clone()).unwrap().working_space, None);
    newer["working_space"] = json!("display-p3");
    let cx: RenderCx = serde_json::from_value(newer).unwrap();
    assert_eq!(cx.working_space, Some(WorkingSpace::DisplayP3));
    assert_eq!(serde_json::from_value::<RenderCx>(serde_json::to_value(&cx).unwrap()).unwrap().working_space, Some(WorkingSpace::DisplayP3));
}
