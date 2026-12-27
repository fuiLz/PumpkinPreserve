use pumpkin_macros::{Event, cancellable};

/// An event that occurs when loot is generated.
#[cancellable]
#[derive(Event, Clone)]
#[event(cancel_only)]
pub struct LootGenerateEvent {
    /// Loot table identifier.
    pub loot_table: String,
    /// Generated loot items. Plugins may inspect or modify this list before items are placed.
    pub loot: Vec<pumpkin_data::item_stack::ItemStack>,
}

impl LootGenerateEvent {
    #[must_use]
    pub const fn new(loot_table: String) -> Self {
        Self {
            loot_table,
            loot: Vec::new(),
            cancelled: false,
        }
    }

    #[must_use]
    pub const fn with_loot(
        loot_table: String,
        loot: Vec<pumpkin_data::item_stack::ItemStack>,
    ) -> Self {
        Self {
            loot_table,
            loot,
            cancelled: false,
        }
    }
}
