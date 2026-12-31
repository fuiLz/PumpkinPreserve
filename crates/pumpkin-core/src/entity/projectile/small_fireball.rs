use crate::entity::projectile::owner::ProjectileOwner;
use std::sync::atomic::Ordering;

use pumpkin_data::damage::DamageType;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_world::world::BlockFlags;

use crate::{
    block::blocks::fire::{FireBlockBase, fire::FireBlock},
    entity::{
        Entity, EntityBase,
        projectile::{HurtingProjectile, ProjectileHit, ThrownItemEntity},
    },
    server::Server,
};

pub struct SmallFireballEntity {
    pub thrown: HurtingProjectile,
}

impl SmallFireballEntity {
    #[must_use]
    pub const fn new(entity: Entity) -> Self {
        let thrown = ThrownItemEntity {
            entity,
            owner: ProjectileOwner::none(),
            gravity: 0.0,
        };
        Self {
            thrown: HurtingProjectile::new(thrown, HurtingProjectile::DEFAULT_ACCELERATION_POWER),
        }
    }

    #[must_use]
    pub fn new_shot(entity: Entity, shooter: &Entity, direction: Vector3<f64>) -> Self {
        let thrown = HurtingProjectile::new(
            ThrownItemEntity::new(entity, shooter, 0.0),
            HurtingProjectile::DEFAULT_ACCELERATION_POWER,
        );
        thrown.assign_directional_movement(direction);
        Self { thrown }
    }
}

impl EntityBase for SmallFireballEntity {
    fn get_projectile_owner(&self) -> Option<&ProjectileOwner> {
        Some(&self.thrown.owner)
    }

    fn on_deflection(&self, by_attack: bool) {
        self.thrown.on_deflection(by_attack);
    }

    fn projectile_acceleration_power(&self) -> Option<f64> {
        Some(self.thrown.acceleration_power())
    }

    fn write_custom_nbt(&self, nbt: &mut NbtCompound) {
        self.thrown.write_nbt(nbt);
    }

    fn read_custom_nbt(&self, nbt: &NbtCompound) {
        self.thrown.read_nbt(nbt);
    }

    fn tick(&self, caller: &dyn EntityBase, server: &Server) {
        self.thrown.process_tick(
            caller,
            server,
            HurtingProjectile::INERTIA,
            HurtingProjectile::LIQUID_INERTIA,
            true,
            |_| true,
            || {},
        );
    }

    fn get_entity(&self) -> &Entity {
        self.thrown.get_entity()
    }

    fn get_living_entity(&self) -> Option<&crate::entity::living::LivingEntity> {
        None
    }
    fn cast_any(&self) -> &dyn std::any::Any {
        self
    }

    fn on_hit(&self, hit: ProjectileHit) {
        let world = self.get_entity().world.load();
        let owner = self.thrown.owner.get(&world);
        match hit {
            ProjectileHit::Entity {
                ref entity,
                hit_pos,
                ..
            } => {
                let target = entity.get_entity();
                let fire_ticks = target.fire_ticks.load(Ordering::Relaxed);
                let mut seconds = 5.0f32;
                let mut combust = true;
                if let Some(server) = world.server.upgrade()
                    && server
                        .plugin_manager
                        .has_handlers::<crate::plugin::api::events::entity::entity_combust_by_entity::EntityCombustByEntityEvent>()
                {
                    let event = server.plugin_manager.fire_blocking(
                        &server,
                        crate::plugin::api::events::entity::entity_combust_by_entity::EntityCombustByEntityEvent::new(
                            target.entity_id,
                            self.get_entity().entity_id,
                            seconds,
                        ),
                    );
                    if event.cancelled {
                        combust = false;
                    } else {
                        seconds = event.duration;
                    }
                }
                if combust && seconds.is_finite() && seconds > 0.0 {
                    target.set_on_fire_for(seconds);
                }
                let damage_type = if owner.is_some() {
                    DamageType::FIREBALL
                } else {
                    DamageType::UNATTRIBUTED_FIREBALL
                };
                if entity.damage_with_context(
                    entity.as_ref(),
                    5.0,
                    damage_type,
                    Some(hit_pos),
                    Some(self),
                    owner.as_deref(),
                ) {
                    crate::enchantment::EnchantmentHelper::do_post_attack_effects(
                        entity.as_ref(),
                        owner.as_deref(),
                        Some(self),
                        damage_type,
                    );
                } else {
                    target.fire_ticks.store(fire_ticks, Ordering::Relaxed);
                }
            }
            ProjectileHit::Block { pos, face, .. } => {
                let griefing = world.level_info.load().game_rules.mob_griefing;
                if owner.as_ref().is_none_or(|owner| owner.get_mob().is_none()) || griefing {
                    let fire_pos = pos.offset(face.to_offset());
                    if world.get_block_state(&fire_pos).is_air() {
                        let fire = FireBlockBase::get_fire_type(&world, &fire_pos);
                        let state = FireBlock.get_state_for_position(&world, &fire, &fire_pos);
                        world.set_block_state(&fire_pos, state, BlockFlags::NOTIFY_ALL);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::ai::test_support;
    use crate::entity::r#type::from_type;
    use crate::plugin::EventPriority;
    use crate::plugin::api::events::entity::entity_combust_by_entity::EntityCombustByEntityEvent;
    use pumpkin_data::dimension::Dimension;
    use pumpkin_data::entity::EntityType;
    use pumpkin_util::math::vector3::Vector3;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicUsize};
    use uuid::Uuid;

    struct CombustByEntityHandler {
        calls: Arc<AtomicUsize>,
        last_combuster: Arc<AtomicI32>,
        cancel: Arc<AtomicBool>,
        override_duration_bits: Arc<AtomicU32>,
    }

    impl crate::plugin::EventRwHandler<EntityCombustByEntityEvent> for CombustByEntityHandler {
        fn handle<'a>(
            &'a self,
            _server: &'a Arc<crate::server::Server>,
            event: &'a mut EntityCombustByEntityEvent,
        ) -> crate::plugin::BoxFuture<'a, ()> {
            self.calls.fetch_add(1, Ordering::Relaxed);
            self.last_combuster
                .store(event.combuster_id, Ordering::Relaxed);
            if self.cancel.load(Ordering::Relaxed) {
                event.cancelled = true;
            } else {
                let bits = self.override_duration_bits.load(Ordering::Relaxed);
                if bits != 0 {
                    event.duration = f32::from_bits(bits);
                }
            }
            Box::pin(async {})
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn small_fireball_hit_fires_combust_by_entity_event()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);

        let calls = Arc::new(AtomicUsize::new(0));
        let last_combuster = Arc::new(AtomicI32::new(-1));
        let cancel = Arc::new(AtomicBool::new(true));
        let override_duration_bits = Arc::new(AtomicU32::new(0));

        server.plugin_manager.register_blocking(
            Arc::new(CombustByEntityHandler {
                calls: calls.clone(),
                last_combuster: last_combuster.clone(),
                cancel: cancel.clone(),
                override_duration_bits: override_duration_bits.clone(),
            }),
            EventPriority::Normal,
            Some("test_small_fireball_combust".to_string()),
        );

        let pos = Vector3::new(0.5, 64.0, 0.5);
        let fireball = SmallFireballEntity::new(Entity::new(
            world.clone(),
            pos,
            &EntityType::SMALL_FIREBALL,
        ));
        let cow = from_type(&EntityType::COW, pos, &world, Uuid::new_v4());

        // Cancelled event prevents fire ticks from being applied.
        assert_eq!(cow.get_entity().fire_ticks.load(Ordering::Relaxed), -1);
        fireball.on_hit(ProjectileHit::Entity {
            entity: cow.clone(),
            hit_pos: pos,
            normal: Vector3::new(0.0, 1.0, 0.0),
        });
        assert_eq!(calls.load(Ordering::Relaxed), 1);
        assert_eq!(
            last_combuster.load(Ordering::Relaxed),
            fireball.get_entity().entity_id
        );
        assert_eq!(cow.get_entity().fire_ticks.load(Ordering::Relaxed), -1);

        // Allowed event with mutated duration applies mutated fire ticks.
        let cow2 = from_type(&EntityType::COW, pos, &world, Uuid::new_v4());
        cancel.store(false, Ordering::Relaxed);
        override_duration_bits.store(3.0f32.to_bits(), Ordering::Relaxed);
        fireball.on_hit(ProjectileHit::Entity {
            entity: cow2.clone(),
            hit_pos: pos,
            normal: Vector3::new(0.0, 1.0, 0.0),
        });
        assert_eq!(calls.load(Ordering::Relaxed), 2);
        assert_eq!(cow2.get_entity().fire_ticks.load(Ordering::Relaxed), 60);

        server.shutdown().await;
        Ok(())
    }
}
