use craft_plugin::prelude::*;

const KEY: &str = "count";

fn counted() -> Result<u64> {
    match host::data(Place::Project, KEY)? {
        Some(bytes) => Ok(serde_json::from_slice(&bytes)?),
        None => Ok(0),
    }
}

#[derive(Default)]
struct Counter {
    error: Option<String>,
}

impl Panel for Counter {
    fn ui(&mut self, ui: &mut Ui) {
        ui.heading("{{title}}");
        if ui.button("Add One") {
            let added = counted().and_then(|count| {
                host::set_data(Place::Project, KEY, &serde_json::to_vec(&(count + 1))?)?;
                Ok(count + 1)
            });
            match added {
                Ok(count) => {
                    host::notify(&format!("{{title}} counted to {count}"));
                    self.error = None;
                }
                Err(error) => self.error = Some(format!("Could not count: {error}")),
            }
        }
        match counted() {
            Ok(count) => ui.label(&format!("Counted {count} in this project")),
            Err(error) => ui.error(&format!("Could not read the count: {error}")),
        }
        if let Some(error) = &self.error {
            ui.error(error);
        }
    }
}

fn plugin() -> Plugin {
    Plugin::new().panel("{{name}}", "{{title}}", Counter::default())
}

craft_plugin::export!(plugin);

#[cfg(test)]
mod tests {
    use craft_plugin::Place;
    use craft_plugin_host::testing::TestPlugin;

    #[test]
    fn the_button_adds_one_to_the_count_kept_with_the_project_and_says_so() {
        let plugin = TestPlugin::of(super::plugin);
        let mut panel = plugin.panel("{{name}}").unwrap();
        panel.click("Add One").unwrap();
        panel.click("Add One").unwrap();
        assert_eq!(plugin.data(Place::Project, "count"), Some(b"2".to_vec()));
        assert_eq!(plugin.notes(), ["{{title}} counted to 1", "{{title}} counted to 2"]);
        assert!(panel.texts().contains(&"Counted 2 in this project".to_string()), "{:?}", panel.texts());
    }

    #[test]
    fn the_panel_shows_the_count_the_project_already_holds() {
        let plugin = TestPlugin::of(super::plugin);
        plugin.set_data(Place::Project, "count", b"7").unwrap();
        let panel = plugin.panel("{{name}}").unwrap();
        assert!(panel.texts().contains(&"Counted 7 in this project".to_string()), "{:?}", panel.texts());
    }
}
