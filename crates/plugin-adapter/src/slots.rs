/// A plugin panel or tool that is open, as the app's own `Panel` and `Tool` enums carry it (`Plugin(SlotId)`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SlotId(pub u32);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Slot {
    pub id: SlotId,
    pub owner: String,
    pub item: String,
}

impl Slot {
    /// The id a saved layout, a keymap or an automation call names this slot by: `plugin.<owner>.<item>`.
    pub fn name(&self) -> String {
        format!("plugin.{}.{}", self.owner, self.item)
    }
}

/// The open plugin panels, or the open plugin tools, in the order they were opened, for the app's dock or tool
/// bar to iterate. An id is never given to a second slot, so one an app still holds after a close names nothing.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Slots {
    next: u32,
    open: Vec<Slot>,
}

pub type PanelSlots = Slots;
pub type ToolSlots = Slots;

impl Slots {
    /// Opens `owner`'s `item`, or finds it when it is already open.
    pub fn open(&mut self, owner: &str, item: &str) -> SlotId {
        if let Some(open) = self.open.iter().find(|slot| slot.owner == owner && slot.item == item) {
            return open.id;
        }
        let id = SlotId(self.next);
        self.next = self.next.saturating_add(1);
        self.open.push(Slot { id, owner: owner.into(), item: item.into() });
        id
    }

    pub fn close(&mut self, id: SlotId) -> Option<Slot> {
        let at = self.open.iter().position(|slot| slot.id == id)?;
        Some(self.open.remove(at))
    }

    /// Closes every slot of `owner`, for when its plugin stops.
    pub fn close_owner(&mut self, owner: &str) -> Vec<Slot> {
        let (closed, kept) = std::mem::take(&mut self.open).into_iter().partition(|slot| slot.owner == owner);
        self.open = kept;
        closed
    }

    pub fn get(&self, id: SlotId) -> Option<&Slot> {
        self.open.iter().find(|slot| slot.id == id)
    }

    /// The open slot named `plugin.<owner>.<item>`.
    pub fn named(&self, name: &str) -> Option<&Slot> {
        self.open.iter().find(|slot| slot.name() == name)
    }

    pub fn iter(&self) -> impl Iterator<Item = &Slot> {
        self.open.iter()
    }
}
