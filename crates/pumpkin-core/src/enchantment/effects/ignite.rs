use std::sync::Arc;

use pumpkin_data::enchantment::LevelBasedValue;
use pumpkin_util::math::vector3::Vector3;

use super::EnchantmentEntityEffectExt;
use crate::entity::player::Player;
use crate::entity::{Entity, EntityBase};
use crate::plugin::api::events::entity::entity_combust_by_entity::EntityCombustByEntityEvent;
use crate::world::World;

/// Enchantment entity effect that sets an entity on fire for a duration calculated from the level.
#[derive(Clone, Debug, PartialEq)]
pub struct Ignite {
    pub duration: LevelBasedValue,
}

impl Ignite {
    #[must_use]
    pub const fn new(duration: LevelBasedValue) -> Self {
        Self { duration }
    }

    /// Applies the ignite effect to an entity for the given enchantment level.
    pub fn apply_to_entity(&self, level: i32, entity: &Entity) {
        let seconds = self.duration.calculate(level);
        entity.set_on_fire_for(seconds);
    }
}

impl EnchantmentEntityEffectExt for Ignite {
    fn apply(
        &self,
        world: &Arc<World>,
        enchantment_level: i32,
        owner: Option<&Arc<Player>>,
        entity: Option<&Entity>,
        _position: Vector3<f64>,
    ) {
        if let Some(entity) = entity {
            let mut seconds = self.duration.calculate(enchantment_level);
            if let Some(owner) = owner
                && let Some(server) = world.server.upgrade()
                && server
                    .plugin_manager
                    .has_handlers::<EntityCombustByEntityEvent>()
            {
                let event = server.plugin_manager.fire_blocking(
                    &server,
                    EntityCombustByEntityEvent::new(
                        entity.entity_id,
                        owner.get_entity().entity_id,
                        seconds,
                    ),
                );
                if event.cancelled {
                    return;
                }
                seconds = event.duration;
            }
            if seconds.is_finite() && seconds > 0.0 {
                entity.set_on_fire_for(seconds);
            }
        }
    }
}
