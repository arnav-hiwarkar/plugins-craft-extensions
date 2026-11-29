use craft_plugin::prelude::*;

const KEY: &str = "pins";

struct PinTool;

impl Tool for PinTool {
    fn event(&mut self, event: &ToolEvent, overlay: &mut Overlay) -> Result<()> {
        let mut pins: Vec<[f64; 2]> = match host::data(Place::Project, KEY)? {
            Some(bytes) => serde_json::from_slice(&bytes)?,
            None => Vec::new(),
        };
        if event.kind == ToolEventKind::Down {
            pins.push(event.comp);
            host::set_data(Place::Project, KEY, &serde_json::to_vec(&pins)?)?;
            host::notify(&format!("{{title}} keeps {} pins", pins.len()));
        }
        for pin in &pins {
            overlay.circle(*pin, 4.0);
        }
        overlay.circle(event.comp, 8.0).text([event.comp[0] + 10.0, event.comp[1]], "{{title}}");
        Ok(())
    }
}

fn plugin() -> Plugin {
    Plugin::new().tool("{{name}}", "{{title}}", PinTool)
}

craft_plugin::export!(plugin);

#[cfg(test)]
mod tests {
    use craft_plugin::{Place, ToolEventKind};
    use craft_plugin_host::testing::{TestPlugin, pointer};

    #[test]
    fn a_click_keeps_a_pin_with_the_project_and_a_move_only_draws() {
        let plugin = TestPlugin::of(super::plugin);
        plugin.tool("{{name}}", pointer(ToolEventKind::Down, [40.0, 30.0])).unwrap();
        let overlay = plugin.tool("{{name}}", pointer(ToolEventKind::Move, [90.0, 60.0])).unwrap();
        assert_eq!(plugin.data(Place::Project, "pins"), Some(b"[[40.0,30.0]]".to_vec()));
        assert_eq!(plugin.notes(), ["{{title}} keeps 1 pins"]);
        assert_eq!(overlay.marks.len(), 3, "one pin, the pointer ring and its label");
    }

    #[test]
    fn damaged_pins_are_reported_and_left_as_they_were() {
        let plugin = TestPlugin::of(super::plugin);
        plugin.set_data(Place::Project, "pins", b"not pins").unwrap();
        assert!(plugin.tool("{{name}}", pointer(ToolEventKind::Down, [10.0, 10.0])).is_err());
        assert_eq!(plugin.data(Place::Project, "pins"), Some(b"not pins".to_vec()));
    }
}
