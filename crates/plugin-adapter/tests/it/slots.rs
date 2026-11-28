use craft_plugin_adapter::{PanelSlots, SlotId};

#[test]
fn an_open_slot_keeps_its_id_and_name_and_a_closed_id_is_never_given_again() {
    let mut panels = PanelSlots::default();
    let inspector = panels.open("acme.glow", "inspector");
    let curves = panels.open("acme.glow", "curves");
    let tracker = panels.open("other.fx", "tracker");
    assert_eq!(panels.open("acme.glow", "inspector"), inspector, "opening an open panel finds it");
    assert_eq!(panels.iter().map(|slot| slot.id).collect::<Vec<SlotId>>(), [inspector, curves, tracker]);

    let slot = panels.get(curves).unwrap();
    assert_eq!(slot.name(), "plugin.acme.glow.curves");
    assert_eq!(panels.named("plugin.acme.glow.curves").map(|slot| slot.id), Some(curves));
    assert_eq!(panels.named("plugin.acme.glow.missing"), None);

    assert_eq!(panels.close(curves).map(|slot| slot.item), Some("curves".into()));
    assert_eq!(panels.close(curves), None);
    assert_eq!(panels.get(curves), None);
    let reopened = panels.open("acme.glow", "curves");
    assert!(![inspector, curves, tracker].contains(&reopened));

    let closed = panels.close_owner("acme.glow");
    assert_eq!(closed.iter().map(|slot| slot.id).collect::<Vec<_>>(), [inspector, reopened]);
    assert_eq!(panels.iter().map(|slot| slot.id).collect::<Vec<_>>(), [tracker]);
}
