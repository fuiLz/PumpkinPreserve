use core::f32;
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicI32, AtomicU32, Ordering},
};

use pumpkin_data::{damage::DamageType, entity::EntityType};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_protocol::codec::var_int::VarInt;
use pumpkin_util::math::{
    boundingbox::BoundingBox,
    vector3::{Axis, Vector3},
};

use crate::{
    block::blocks::bubble_column::SURFACE_UPWARD_ACCELERATION,
    server::Server,
    world::{
        World,
        entity_islands::{self, AuditedReach},
    },
};

use super::{Entity, EntityBase, living::LivingEntity, player::Player, weak_slot::WeakSlot};

pub struct ExperienceOrbEntity {
    entity: Entity,
    amount: AtomicU32,
    count: AtomicU32,
    health: AtomicI32,
    orb_age: AtomicU32,
    following_player: WeakSlot<Player>,
    merge_reserved: AtomicBool,
}

struct OrbMergeReservation<'a> {
    low: &'a AtomicBool,
    high: &'a AtomicBool,
}

impl<'a> OrbMergeReservation<'a> {
    fn acquire(a: &'a ExperienceOrbEntity, b: &'a ExperienceOrbEntity) -> Option<Self> {
        if std::ptr::eq(a, b) {
            return None;
        }
        let (low, high) = if a.entity.entity_id <= b.entity.entity_id {
            (a, b)
        } else {
            (b, a)
        };
        if low
            .merge_reserved
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return None;
        }
        if high
            .merge_reserved
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            low.merge_reserved.store(false, Ordering::Release);
            return None;
        }
        Some(Self {
            low: &low.merge_reserved,
            high: &high.merge_reserved,
        })
    }
}

impl Drop for OrbMergeReservation<'_> {
    fn drop(&mut self) {
        self.high.store(false, Ordering::Release);
        self.low.store(false, Ordering::Release);
    }
}

impl ExperienceOrbEntity {
    #[cfg(test)]
    pub(crate) fn experience_amount(&self) -> u32 {
        self.amount.load(Ordering::Relaxed)
    }

    #[cfg(test)]
    pub(crate) fn count(&self) -> u32 {
        self.count.load(Ordering::Relaxed)
    }

    const AIR_DRAG: f32 = 0.98;
    const DEFAULT_HEALTH: i32 = 5;
    const LIFETIME: u32 = 6000;
    const ENTITY_SCAN_PERIOD: u32 = 20;
    const ORB_GROUPS_PER_AREA: usize = 40;
    const ORB_MERGE_DISTANCE: f64 = 0.5;

    pub fn new(entity: Entity, amount: u32) -> Self {
        entity.yaw.store(rand::random::<f32>() * 360.0);
        Self {
            entity,
            amount: AtomicU32::new(amount),
            count: AtomicU32::new(1),
            health: AtomicI32::new(Self::DEFAULT_HEALTH),
            orb_age: AtomicU32::new(0),
            following_player: WeakSlot::new(),
            merge_reserved: AtomicBool::new(false),
        }
    }

    fn can_merge_with(&self, other: &Self) -> bool {
        other.entity.entity_id != self.entity.entity_id
            && !self.entity.is_removed()
            && !other.entity.is_removed()
            && self.count.load(Ordering::Relaxed) > 0
            && other.count.load(Ordering::Relaxed) > 0
            && self.amount.load(Ordering::Relaxed) == other.amount.load(Ordering::Relaxed)
    }

    fn try_merge_with(&self, other: &Self) -> bool {
        let Some(_guard) = OrbMergeReservation::acquire(self, other) else {
            return false;
        };
        if !self.can_merge_with(other) {
            return false;
        }
        let other_count = other.count.swap(0, Ordering::AcqRel);
        if other_count == 0 {
            return false;
        }
        let _ = self
            .count
            .fetch_update(Ordering::AcqRel, Ordering::Relaxed, |current| {
                Some(current.saturating_add(other_count))
            });
        let other_age = other.orb_age.load(Ordering::Relaxed);
        self.orb_age.fetch_min(other_age, Ordering::Relaxed);
        other.entity.remove();
        true
    }

    fn scan_for_merges(&self) {
        if self.entity.is_removed() || self.count.load(Ordering::Relaxed) == 0 {
            return;
        }
        let world = self.entity.world.load();
        let search_box = self.entity.bounding_box.load().expand(
            Self::ORB_MERGE_DISTANCE,
            Self::ORB_MERGE_DISTANCE,
            Self::ORB_MERGE_DISTANCE,
        );
        for candidate in world
            .get_entities_of_type_at_box(&search_box, |ty| ty.id == EntityType::EXPERIENCE_ORB.id)
        {
            if let Some(other) = candidate.cast_any().downcast_ref::<Self>()
                && self.can_merge_with(other)
            {
                self.try_merge_with(other);
            }
        }
    }

    fn try_merge_to_existing(world: &Arc<World>, position: Vector3<f64>, value: u32) -> bool {
        let search_box = BoundingBox::new(
            position.add_raw(-0.5, -0.5, -0.5),
            position.add_raw(0.5, 0.5, 0.5),
        );
        let candidates: Vec<Arc<dyn EntityBase>> = world
            .get_entities_of_type_at_box(&search_box, |ty| ty.id == EntityType::EXPERIENCE_ORB.id)
            .into_iter()
            .filter(|candidate| {
                candidate
                    .cast_any()
                    .downcast_ref::<Self>()
                    .is_some_and(|orb| {
                        !orb.entity.is_removed()
                            && orb.count.load(Ordering::Relaxed) > 0
                            && orb.amount.load(Ordering::Relaxed) == value
                    })
            })
            .collect();
        if candidates.len() < Self::ORB_GROUPS_PER_AREA {
            return false;
        }
        for candidate in &candidates {
            if let Some(target) = candidate.cast_any().downcast_ref::<Self>()
                && target
                    .count
                    .fetch_update(Ordering::AcqRel, Ordering::Relaxed, |current| {
                        (current > 0).then(|| current.saturating_add(1))
                    })
                    .is_ok()
            {
                target.orb_age.store(0, Ordering::Relaxed);
                return true;
            }
        }
        false
    }

    pub fn spawn(world: &Arc<World>, position: Vector3<f64>, amount: u32) {
        Self::spawn_with_direction(world, position, Vector3::new(0.0, 0.0, 0.0), amount);
    }

    /// Spawns a single orb with `amount`, like vanilla `new ExperienceOrb(level, pos, Vec3.ZERO, amount)`.
    pub fn spawn_single(world: &Arc<World>, position: Vector3<f64>, amount: u32) {
        if amount == 0 {
            return;
        }
        let orb = Arc::new(Self::new_with_direction(
            world,
            position,
            Vector3::new(0.0, 0.0, 0.0),
            amount,
        ));
        world.spawn_entity(orb);
    }

    fn new_with_direction(
        world: &Arc<World>,
        position: Vector3<f64>,
        direction: Vector3<f64>,
        amount: u32,
    ) -> Self {
        let entity = Entity::new(world.clone(), position, &EntityType::EXPERIENCE_ORB);
        let orb = Self::new(entity, amount);
        let mut velocity = Vector3::new(
            (rand::random::<f64>() * 0.2 - 0.1) * 2.0,
            rand::random::<f64>() * 0.2 * 2.0,
            (rand::random::<f64>() * 0.2 - 0.1) * 2.0,
        );
        if direction.length_squared() > 0.0 && direction.dot(&velocity) < 0.0 {
            velocity = velocity.multiply(-1.0, -1.0, -1.0);
        }
        let size = orb.entity.bounding_box.load().get_average_side_length();
        let offset = direction.normalize() * (size * 0.5);
        orb.entity.set_pos(position.add(&offset));
        orb.entity.set_velocity(velocity);
        if !world.is_space_empty(orb.entity.bounding_box.load()) {
            orb.unstuck_if_possible(size);
        }
        orb
    }

    fn unstuck_if_possible(&self, max_distance: f64) {
        let bounding_box = self.entity.bounding_box.load();
        let size = bounding_box.max - bounding_box.min;
        let center = (bounding_box.min + bounding_box.max) * 0.5;
        let half_distance = Vector3::new(max_distance, max_distance, max_distance) * 0.5;
        let allowed_centers = BoundingBox {
            min: center - half_distance,
            max: center + half_distance,
        };
        let world = self.entity.world.load();
        let (mut collisions, _) =
            world.get_block_collisions(allowed_centers.expand(size.x, size.y, size.z), self);
        {
            let border = world
                .worldborder
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let half = border.new_diameter * 0.5;
            let epsilon = f64::from(1.0e-5f32);
            collisions.retain(|shape| {
                shape.min.x >= border.center_x - half
                    && shape.max.x - epsilon < border.center_x + half
                    && shape.min.z >= border.center_z - half
                    && shape.max.z - epsilon < border.center_z + half
            });
        };
        let expanded_collisions = collisions
            .into_iter()
            .map(|shape| shape.expand(size.x * 0.5, size.y * 0.5, size.z * 0.5));
        if let Some(position) = closest_free_center(allowed_centers, center, expanded_collisions) {
            self.entity
                .set_pos(position.add_raw(0.0, -size.y * 0.5, 0.0));
        }
    }

    pub fn spawn_with_direction(
        world: &Arc<World>,
        position: Vector3<f64>,
        direction: Vector3<f64>,
        amount: u32,
    ) {
        let mut amount = amount;
        while amount > 0 {
            let i = Self::round_to_orb_size(amount);
            amount -= i;
            if !Self::try_merge_to_existing(world, position, i) {
                let orb = Arc::new(Self::new_with_direction(world, position, direction, i));
                world.spawn_entity(orb);
            }
        }
    }

    /// Vanilla `ExperienceOrb.followNearbyPlayer`
    /// accelerate towards a player within 8 blocks.
    fn follow_nearby_player(&self) {
        let entity = &self.entity;
        let pos = entity.pos.load();
        let lost = self.following_player.get().is_none_or(|player| {
            player.get_entity().is_removed()
                || player.is_spectator()
                || player.get_entity().pos.load().squared_distance_to_vec(&pos) > 64.0
        });
        if lost {
            let nearest = entity.world.load().get_nearest_player(pos, 8.0, |player| {
                !player.is_spectator() && !player.living_entity.is_dead_or_dying()
            });
            match nearest {
                Some(player) => self.following_player.set(&player),
                None => self.following_player.clear(),
            }
        }
        let Some(player) = self.following_player.get() else {
            return;
        };

        let target = player.get_entity();
        let target_pos = target
            .pos
            .load()
            .add_raw(0.0, target.get_eye_height() / 2.0, 0.0);
        let delta = target_pos.sub(&pos);
        let power = 1.0 - delta.length() / 8.0;
        entity
            .velocity
            .store(entity.velocity.load() + delta.normalize() * (power * power * 0.1));
        entity.velocity_dirty.store(true, Ordering::SeqCst);
    }

    const fn round_to_orb_size(value: u32) -> u32 {
        if value >= 2477 {
            2477
        } else if value >= 1237 {
            1237
        } else if value >= 617 {
            617
        } else if value >= 307 {
            307
        } else if value >= 149 {
            149
        } else if value >= 73 {
            73
        } else if value >= 37 {
            37
        } else if value >= 17 {
            17
        } else if value >= 7 {
            7
        } else if value >= 3 {
            3
        } else {
            1
        }
    }
}

fn closest_free_center(
    allowed_centers: BoundingBox,
    center: Vector3<f64>,
    collisions: impl Iterator<Item = BoundingBox>,
) -> Option<Vector3<f64>> {
    // Subtract expanded collision boxes, matching vanilla's ONLY_FIRST shape operation.
    let mut free_boxes = vec![allowed_centers];
    for collision in collisions {
        let mut remaining = Vec::new();
        for mut free in free_boxes {
            if !free.intersects(&collision) {
                remaining.push(free);
                continue;
            }
            for axis in [Axis::X, Axis::Y, Axis::Z] {
                if free.min.get_axis(axis) < collision.min.get_axis(axis) {
                    let mut piece = free;
                    piece.max.set_axis(axis, collision.min.get_axis(axis));
                    remaining.push(piece);
                    free.min.set_axis(axis, collision.min.get_axis(axis));
                }
                if free.max.get_axis(axis) > collision.max.get_axis(axis) {
                    let mut piece = free;
                    piece.min.set_axis(axis, collision.max.get_axis(axis));
                    remaining.push(piece);
                    free.max.set_axis(axis, collision.max.get_axis(axis));
                }
            }
        }
        free_boxes = remaining;
    }
    free_boxes
        .into_iter()
        .map(|free| {
            Vector3::new(
                center.x.clamp(free.min.x, free.max.x),
                center.y.clamp(free.min.y, free.max.y),
                center.z.clamp(free.min.z, free.max.z),
            )
        })
        .min_by(|a, b| {
            a.squared_distance_to_vec(&center)
                .total_cmp(&b.squared_distance_to_vec(&center))
        })
}

impl EntityBase for ExperienceOrbEntity {
    /// Vanilla `ExperienceOrb.doWaterSplashEffect` does nothing.
    fn do_water_splash_effect(&self, _caller: &dyn EntityBase) {}

    fn audited_reach(&self) -> Option<AuditedReach> {
        let entity = &self.entity;
        let world = entity.world.load();
        let fluid_push = super::max_fluid_push_speed(world.dimension.fast_lava);
        let velocity = entity.velocity.load();
        let mut reach = AuditedReach {
            bounding_box: entity.bounding_box.load(),
            motion: (
                velocity.x.hypot(velocity.z) + fluid_push,
                velocity.y.abs() + self.get_gravity() + SURFACE_UPWARD_ACCELERATION + fluid_push,
            ),
            entities: Self::ORB_MERGE_DISTANCE,
            players: 0.0,
            block_reads: 1.0,
            route: None,
            changes_blocks: false,
            global: false,
            links: entity_islands::links_of(self),
        };
        reach.scan_contact_blocks(&world);
        Some(reach)
    }

    fn init_data_tracker(&self) {
        let value = i32::try_from(self.amount.load(Ordering::Relaxed)).unwrap_or(i32::MAX);
        self.entity.set_synced_data(
            pumpkin_data::tracked_data::experience_orb::DATA_VALUE,
            VarInt(value),
        );
    }

    fn write_custom_nbt(&self, nbt: &mut NbtCompound) {
        nbt.put_short("Health", self.health.load(Ordering::Relaxed) as i16);
        nbt.put_short(
            "Age",
            i16::try_from(self.orb_age.load(Ordering::Relaxed)).unwrap_or(i16::MAX),
        );
        nbt.put_short(
            "Value",
            i16::try_from(self.amount.load(Ordering::Relaxed)).unwrap_or(i16::MAX),
        );
        nbt.put_int(
            "Count",
            i32::try_from(self.count.load(Ordering::Relaxed)).unwrap_or(i32::MAX),
        );
    }

    fn read_custom_nbt(&self, nbt: &NbtCompound) {
        self.health.store(
            nbt.get_short("Health")
                .map_or(Self::DEFAULT_HEALTH, i32::from),
            Ordering::Relaxed,
        );
        self.orb_age.store(
            nbt.get_short("Age")
                .map_or(0, |age| u32::try_from(age).unwrap_or(0)),
            Ordering::Relaxed,
        );
        let value = nbt
            .get_short("Value")
            .map_or(1, |value| u32::try_from(value).unwrap_or(0));
        self.amount.store(value, Ordering::Relaxed);
        self.entity.set_synced_data(
            pumpkin_data::tracked_data::experience_orb::DATA_VALUE,
            VarInt(i32::try_from(value).unwrap_or(i32::MAX)),
        );
        self.count.store(
            nbt.get_int("Count")
                .map_or(1, |count| u32::try_from(count).unwrap_or(1).max(1)),
            Ordering::Relaxed,
        );
    }

    fn tick(&self, caller: &dyn EntityBase, server: &Server) {
        use rand::RngExt;
        let entity = &self.entity;
        entity.tick(caller, server);
        let bounding_box = entity.bounding_box.load();

        let original_velo = entity.velocity.load();

        let mut velo = original_velo;

        let no_physics = !self
            .entity
            .world
            .load()
            .is_space_empty(bounding_box.expand(-1.0e-7, -1.0e-7, -1.0e-7));
        self.entity.no_physics.store(no_physics, Ordering::Relaxed);
        if entity.touching_water.load(Ordering::Relaxed) && entity.water_height.load() > 0.1 {
            // Vanilla `ExperienceOrb.setUnderwaterMovement`
            velo.x *= 0.99;
            velo.z *= 0.99;
            if velo.y < 0.06 {
                velo.y += 5.0e-4;
            }
        } else if entity.touching_lava.load(Ordering::Relaxed) && entity.lava_height.load() > 0.1 {
            // Vanilla lava bounce + burn sound (lava damage is applied by FlowingLava::on_entity_collision)
            let mut rng = rand::rng();
            velo.x = (rng.random::<f64>() - rng.random::<f64>()) * 0.2;
            velo.y = 0.2;
            velo.z = (rng.random::<f64>() - rng.random::<f64>()) * 0.2;
            self.play_entity_sound(
                pumpkin_data::sound::Sound::EntityGenericBurn,
                0.4,
                rng.random::<f32>().mul_add(0.4, 2.0),
            );
        } else if !no_physics {
            velo.y -= self.get_gravity();
        }

        entity.velocity.store(velo);
        self.follow_nearby_player();
        let velo = entity.velocity.load();

        entity.move_entity(caller, velo);

        entity.apply_effects_from_blocks(caller);

        let on_ground = entity.on_ground.load(Ordering::Relaxed);
        let mut friction = Self::AIR_DRAG;
        if on_ground {
            let pos = entity.get_on_pos_with_offset(0.999_999);
            let block = entity.world.load().get_block(&pos);
            friction *= block.slipperiness;
        }
        let mut velocity = entity.velocity.load() * f64::from(friction);
        if on_ground && velo.y < -self.get_gravity() {
            velocity.y = -velo.y * 0.4;
        }
        entity.velocity.store(velocity);

        let age = self.orb_age.fetch_add(1, Ordering::Relaxed);
        if age % Self::ENTITY_SCAN_PERIOD == 1 {
            self.scan_for_merges();
        }
        if age >= Self::LIFETIME {
            entity.remove();
        }
    }

    fn get_entity(&self) -> &Entity {
        &self.entity
    }

    fn receives_player_touch(&self) -> bool {
        true
    }

    fn damage_with_context(
        &self,
        _caller: &dyn EntityBase,
        amount: f32,
        damage_type: DamageType,
        _position: Option<Vector3<f64>>,
        _source: Option<&dyn EntityBase>,
        cause: Option<&dyn EntityBase>,
    ) -> bool {
        if self.entity.is_removed() || self.entity.is_invulnerable_to(&damage_type, cause) {
            return false;
        }

        let event_world = self.entity.world.load_full();
        let mut event = crate::plugin::api::events::entity::entity_damage::EntityDamageEvent::new(
            event_world.clone(),
            self.entity.entity_id,
            damage_type,
            amount,
        );
        if let Some(server) = event_world.server.upgrade() {
            event = server.plugin_manager.fire_blocking(&server, event);
        }
        if event.cancelled {
            return false;
        }
        if !event.damage.is_finite() || event.damage <= 0.0 {
            return false;
        }

        self.entity.velocity_dirty.store(true, Ordering::Relaxed);
        let mut health = self.health.load(Ordering::Relaxed);
        loop {
            let remaining = (health as f32 - event.damage) as i32;
            match self.health.compare_exchange_weak(
                health,
                remaining,
                Ordering::AcqRel,
                Ordering::Relaxed,
            ) {
                Ok(_) => {
                    if remaining <= 0 {
                        self.entity.remove();
                    }
                    return true;
                }
                Err(current) => health = current,
            }
        }
    }

    fn on_player_collision(&self, player: &Arc<Player>) {
        if self.entity.is_removed() || self.count.load(Ordering::Relaxed) == 0 {
            return;
        }
        let can_pickup = if let Ok(mut delay) = player.experience_pick_up_delay.try_lock()
            && *delay == 0
        {
            *delay = 2;
            true
        } else {
            false
        };
        if can_pickup {
            let Ok(previous_count) =
                self.count
                    .fetch_update(Ordering::AcqRel, Ordering::Relaxed, |current| {
                        current.checked_sub(1)
                    })
            else {
                return;
            };
            player.living_entity.pickup(&self.entity, 1);
            let amount = i32::try_from(self.amount.load(Ordering::Relaxed)).unwrap_or(i32::MAX);
            let remaining = player.apply_mending_from_xp(amount);
            if remaining > 0 {
                player.add_experience_points(remaining);
            }
            if previous_count <= 1 {
                self.entity.remove();
            }
        }
    }

    fn get_living_entity(&self) -> Option<&LivingEntity> {
        None
    }
    fn get_gravity(&self) -> f64 {
        0.03
    }

    fn cast_any(&self) -> &dyn std::any::Any {
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unstuck_selects_nearest_free_center_and_leaves_enclosed_orbs_in_place() {
        let allowed = BoundingBox {
            min: Vector3::new(0.0, 0.0, 0.0),
            max: Vector3::new(1.0, 1.0, 1.0),
        };
        let center = Vector3::new(0.5, 0.5, 0.5);
        let wall = BoundingBox {
            min: Vector3::new(-1.0, -1.0, -1.0),
            max: Vector3::new(0.75, 2.0, 2.0),
        };
        let floor = BoundingBox {
            min: Vector3::new(-1.0, -1.0, -1.0),
            max: Vector3::new(2.0, 0.625, 2.0),
        };
        assert_eq!(
            closest_free_center(allowed, center, [wall, floor].into_iter()),
            Some(Vector3::new(0.75, 0.625, 0.5))
        );
        assert_eq!(
            closest_free_center(allowed, center, [allowed].into_iter()),
            None
        );
    }

    #[tokio::test]
    async fn experience_orb_merges_same_value_and_preserves_min_age()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let world = crate::entity::ai::test_support::world(&folder);

        let orb_a = Arc::new(ExperienceOrbEntity::new(
            Entity::new(
                world.clone(),
                Vector3::new(0.5, 64.0, 0.5),
                &EntityType::EXPERIENCE_ORB,
            ),
            7,
        ));
        orb_a.count.store(2, Ordering::Relaxed);
        orb_a.orb_age.store(50, Ordering::Relaxed);

        let orb_b = Arc::new(ExperienceOrbEntity::new(
            Entity::new(
                world.clone(),
                Vector3::new(0.7, 64.0, 0.5),
                &EntityType::EXPERIENCE_ORB,
            ),
            7,
        ));
        orb_b.count.store(3, Ordering::Relaxed);
        orb_b.orb_age.store(10, Ordering::Relaxed);

        let orb_other_value = Arc::new(ExperienceOrbEntity::new(
            Entity::new(
                world.clone(),
                Vector3::new(0.6, 64.0, 0.5),
                &EntityType::EXPERIENCE_ORB,
            ),
            3,
        ));

        world.spawn_entity(orb_a.clone());
        world.spawn_entity(orb_b.clone());
        world.spawn_entity(orb_other_value.clone());

        orb_a.scan_for_merges();

        assert_eq!(orb_a.count(), 5);
        assert_eq!(orb_a.orb_age.load(Ordering::Relaxed), 10);
        assert!(orb_b.entity.is_removed());
        assert_eq!(orb_b.count(), 0);
        assert!(!orb_other_value.entity.is_removed());
        assert_eq!(orb_other_value.count(), 1);

        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn experience_orb_nbt_round_trip_persists_value_count_and_age()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let world = crate::entity::ai::test_support::world(&folder);

        let orb = ExperienceOrbEntity::new(
            Entity::new(
                world.clone(),
                Vector3::new(0.5, 64.0, 0.5),
                &EntityType::EXPERIENCE_ORB,
            ),
            17,
        );
        orb.count.store(4, Ordering::Relaxed);
        orb.orb_age.store(120, Ordering::Relaxed);
        orb.health.store(3, Ordering::Relaxed);

        let mut nbt = NbtCompound::new();
        orb.write_custom_nbt(&mut nbt);

        let loaded = ExperienceOrbEntity::new(
            Entity::new(
                world.clone(),
                Vector3::new(0.5, 64.0, 0.5),
                &EntityType::EXPERIENCE_ORB,
            ),
            1,
        );
        loaded.read_custom_nbt(&nbt);

        assert_eq!(loaded.experience_amount(), 17);
        assert_eq!(loaded.count(), 4);
        assert_eq!(loaded.orb_age.load(Ordering::Relaxed), 120);
        assert_eq!(loaded.health.load(Ordering::Relaxed), 3);

        // Missing or non-positive Count defaults to 1.
        let mut invalid = NbtCompound::new();
        invalid.put_int("Count", 0);
        loaded.read_custom_nbt(&invalid);
        assert_eq!(loaded.count(), 1);

        world.level.shutdown().await;
        Ok(())
    }
}
