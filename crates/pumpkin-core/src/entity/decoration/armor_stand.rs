use pumpkin_data::block_state::PistonBehavior;
use std::sync::atomic::{AtomicI32, AtomicI64, AtomicU8, Ordering};

use crate::entity::{Entity, EntityBase, living::LivingEntity};
use crossbeam::atomic::AtomicCell;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::{
    Block,
    attributes::Attributes,
    damage::DamageType,
    data_component_impl::{EquipmentSlot, EquipmentType, EquippableImpl},
    entity::{EntityStatus, EntityType},
    game_event::GameEvent,
    item::Item,
    sound::{Sound, SoundCategory},
    tag::{self, Taggable},
    tracked_data,
};
use pumpkin_inventory::entity_equipment::EntityEquipment;
use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};
use pumpkin_protocol::bedrock::server::actor_event::ActorEventID;
use pumpkin_util::math::{
    boundingbox::EntityDimensions, euler_angle::EulerAngle, vector3::Vector3,
};

#[derive(Debug, Clone, Copy)]
pub struct PackedRotation {
    pub head: EulerAngle,
    pub body: EulerAngle,
    pub left_arm: EulerAngle,
    pub right_arm: EulerAngle,
    pub left_leg: EulerAngle,
    pub right_leg: EulerAngle,
}

impl Default for PackedRotation {
    fn default() -> Self {
        Self {
            head: EulerAngle::new(0.0, 0.0, 0.0),
            body: EulerAngle::new(0.0, 0.0, 0.0),
            left_arm: EulerAngle::new(-10.0, 0.0, -10.0),
            right_arm: EulerAngle::new(-15.0, 0.0, 10.0),
            left_leg: EulerAngle::new(-1.0, 0.0, -1.0),
            right_leg: EulerAngle::new(1.0, 0.0, 1.0),
        }
    }
}

impl From<PackedRotation> for NbtTag {
    fn from(val: PackedRotation) -> Self {
        let mut compound = NbtCompound::new();
        compound.put("Head", val.head);
        compound.put("Body", val.body);
        compound.put("LeftArm", val.left_arm);
        compound.put("RightArm", val.right_arm);
        compound.put("LeftLeg", val.left_leg);
        compound.put("RightLeg", val.right_leg);
        Self::Compound(compound)
    }
}

impl From<NbtTag> for PackedRotation {
    #[expect(clippy::unnecessary_fallible_conversions)]
    fn from(tag: NbtTag) -> Self {
        if let NbtTag::Compound(compound) = tag {
            fn get_rotation(
                compound: &NbtCompound,
                key: &'static str,
                default: EulerAngle,
            ) -> EulerAngle {
                compound
                    .get(key)
                    .and_then(|tag| tag.clone().try_into().ok())
                    .unwrap_or(default)
            }

            let default = Self::default();

            Self {
                head: get_rotation(&compound, "Head", default.head),
                body: get_rotation(&compound, "Body", default.body),
                left_arm: get_rotation(&compound, "LeftArm", default.left_arm),
                right_arm: get_rotation(&compound, "RightArm", default.right_arm),
                left_leg: get_rotation(&compound, "LeftLeg", default.left_leg),
                right_leg: get_rotation(&compound, "RightLeg", default.right_leg),
            }
        } else {
            Self::default()
        }
    }
}

pub struct ArmorStandEntity {
    pub(crate) last_damage: std::sync::OnceLock<super::LastDamage>,
    living_entity: LivingEntity,

    armor_stand_flags: AtomicU8,
    last_hit_time: AtomicI64,
    disabled_slots: AtomicI32,

    rotation: AtomicCell<PackedRotation>,
}

impl ArmorStandEntity {
    pub fn new(entity: Entity) -> Self {
        let living_entity = LivingEntity::new(entity);
        let packed_rotation = PackedRotation::default();

        Self {
            last_damage: std::sync::OnceLock::new(),
            living_entity,
            armor_stand_flags: AtomicU8::new(0),
            last_hit_time: AtomicI64::new(0),
            disabled_slots: AtomicI32::new(0),
            rotation: AtomicCell::new(packed_rotation),
        }
    }

    pub fn set_small(&self, small: bool) {
        self.set_bit_field(ArmorStandFlags::Small, small);
    }

    pub fn is_small(&self) -> bool {
        (self.armor_stand_flags.load(Ordering::Relaxed) & ArmorStandFlags::Small as u8) != 0
    }

    pub fn set_show_arms(&self, show_arms: bool) {
        self.set_bit_field(ArmorStandFlags::ShowArms, show_arms);
    }

    pub fn should_show_arms(&self) -> bool {
        (self.armor_stand_flags.load(Ordering::Relaxed) & ArmorStandFlags::ShowArms as u8) != 0
    }

    pub fn set_hide_base_plate(&self, hide_base_plate: bool) {
        self.set_bit_field(ArmorStandFlags::HideBasePlate, hide_base_plate);
    }

    pub fn should_show_base_plate(&self) -> bool {
        (self.armor_stand_flags.load(Ordering::Relaxed) & ArmorStandFlags::HideBasePlate as u8) == 0
    }

    pub fn set_marker(&self, marker: bool) {
        self.set_bit_field(ArmorStandFlags::Marker, marker);
    }

    pub fn is_marker(&self) -> bool {
        (self.armor_stand_flags.load(Ordering::Relaxed) & ArmorStandFlags::Marker as u8) != 0
    }

    fn set_bit_field(&self, bit_field: ArmorStandFlags, set: bool) {
        let current = self.armor_stand_flags.load(Ordering::Relaxed);
        let new_value = if set {
            current | bit_field as u8
        } else {
            current & !(bit_field as u8)
        };
        self.armor_stand_flags.store(new_value, Ordering::Relaxed);
        self.get_entity()
            .set_synced_data(tracked_data::armor_stand::DATA_CLIENT_FLAGS, new_value);
        self.update_dimensions();
    }

    fn sync_pose_data(&self, packed: &PackedRotation) {
        let entity = self.get_entity();
        let to_vec = |angle: EulerAngle| Vector3::new(angle.pitch, angle.yaw, angle.roll);
        entity.set_synced_data(
            tracked_data::armor_stand::DATA_HEAD_POSE,
            to_vec(packed.head),
        );
        entity.set_synced_data(
            tracked_data::armor_stand::DATA_BODY_POSE,
            to_vec(packed.body),
        );
        entity.set_synced_data(
            tracked_data::armor_stand::DATA_LEFT_ARM_POSE,
            to_vec(packed.left_arm),
        );
        entity.set_synced_data(
            tracked_data::armor_stand::DATA_RIGHT_ARM_POSE,
            to_vec(packed.right_arm),
        );
        entity.set_synced_data(
            tracked_data::armor_stand::DATA_LEFT_LEG_POSE,
            to_vec(packed.left_leg),
        );
        entity.set_synced_data(
            tracked_data::armor_stand::DATA_RIGHT_LEG_POSE,
            to_vec(packed.right_leg),
        );
    }

    /// Vanilla `ArmorStand.getDefaultDimensions`: a marker has no size, a small stand half.
    fn update_dimensions(&self) {
        let dimensions = if self.is_marker() {
            EntityDimensions::new(0.0, 0.0, 0.0)
        } else if self.is_small() {
            let size = Entity::type_dimensions(&EntityType::ARMOR_STAND).scale(0.5);
            EntityDimensions::new(size.width, size.height, 0.9875)
        } else {
            Entity::type_dimensions(&EntityType::ARMOR_STAND)
        };
        self.living_entity.entity.set_default_dimensions(dimensions);
    }

    pub fn can_use_slot(&self, slot: &EquipmentSlot) -> bool {
        !matches!(slot, EquipmentSlot::Body(_) | EquipmentSlot::Saddle(_))
            && !self.is_slot_disabled(slot)
    }

    #[must_use]
    const fn disabled_slot_bit(slot: &EquipmentSlot, offset: i32) -> i32 {
        1 << (slot.get_slot_index() + offset)
    }

    pub fn is_slot_disabled(&self, slot: &EquipmentSlot) -> bool {
        let disabled_slots = self.disabled_slots.load(Ordering::Relaxed);
        (disabled_slots & Self::disabled_slot_bit(slot, 0)) != 0
            || (slot.slot_type() == EquipmentType::Hand && !self.should_show_arms())
    }

    #[must_use]
    pub fn is_slot_remove_disabled(&self, slot: &EquipmentSlot) -> bool {
        let disabled_slots = self.disabled_slots.load(Ordering::Relaxed);
        self.is_slot_disabled(slot) || (disabled_slots & Self::disabled_slot_bit(slot, 8)) != 0
    }

    #[must_use]
    pub fn is_slot_place_disabled(&self, slot: &EquipmentSlot) -> bool {
        let disabled_slots = self.disabled_slots.load(Ordering::Relaxed);
        self.is_slot_disabled(slot) || (disabled_slots & Self::disabled_slot_bit(slot, 16)) != 0
    }

    pub fn set_slot_disabled(&self, slot: &EquipmentSlot, disabled: bool) {
        let slot_bit = Self::disabled_slot_bit(slot, 0);
        let current = self.disabled_slots.load(Ordering::Relaxed);

        let new_val = if disabled {
            current | slot_bit
        } else {
            current & !slot_bit
        };

        self.disabled_slots.store(new_val, Ordering::Relaxed);
    }

    pub fn is_invisible(&self) -> bool {
        self.get_entity().invisible.load(Ordering::Relaxed)
    }

    pub fn pack_rotation(&self) -> PackedRotation {
        self.rotation.load()
    }

    pub fn unpack_rotation(&self, packed: &PackedRotation) {
        self.rotation.store(packed.to_owned());
        self.sync_pose_data(packed);
    }

    /// Resolves the clicked equipment slot from a local hit offset relative to the armor stand's
    /// feet, matching vanilla `ArmorStand.getClickedSlot(Vec3)`.
    #[must_use]
    pub fn get_clicked_slot(&self, click_offset: Vector3<f64>) -> EquipmentSlot {
        let equipment = self
            .living_entity
            .entity_equipment
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.get_clicked_slot_with_equipment(click_offset, &equipment)
    }

    fn get_clicked_slot_with_equipment(
        &self,
        click_offset: Vector3<f64>,
        equipment: &EntityEquipment,
    ) -> EquipmentSlot {
        let is_small = self.is_small();
        let scale = self.living_entity.get_attribute_value(&Attributes::SCALE);
        let scaled_y = if scale > 0.0 {
            click_offset.y / scale
        } else {
            click_offset.y
        };
        let y = if is_small { scaled_y * 2.0 } else { scaled_y };
        let has_item = |slot: &EquipmentSlot| !equipment.get(slot).is_empty();

        if y >= 0.1
            && y < 0.1 + if is_small { 0.8 } else { 0.45 }
            && has_item(&EquipmentSlot::FEET)
        {
            EquipmentSlot::FEET
        } else if y >= 0.9 + if is_small { 0.3 } else { 0.0 }
            && y < 0.9 + if is_small { 1.0 } else { 0.7 }
            && has_item(&EquipmentSlot::CHEST)
        {
            EquipmentSlot::CHEST
        } else if y >= 0.4
            && y < 0.4 + if is_small { 1.0 } else { 0.8 }
            && has_item(&EquipmentSlot::LEGS)
        {
            EquipmentSlot::LEGS
        } else if y >= 1.6 && has_item(&EquipmentSlot::HEAD) {
            EquipmentSlot::HEAD
        } else if !has_item(&EquipmentSlot::MAIN_HAND) && has_item(&EquipmentSlot::OFF_HAND) {
            EquipmentSlot::OFF_HAND
        } else {
            EquipmentSlot::MAIN_HAND
        }
    }

    /// Handles a player manipulating an equipment slot on this armor stand, optionally using a
    /// local `click_offset` (from Java `InteractAt`) to choose the slot when clicking empty-handed.
    ///
    /// Fires [`crate::plugin::api::events::player::player_armor_stand_manipulate::PlayerArmorStandManipulateEvent`]
    /// without holding the equipment lock so plugin handlers can inspect state or cancel cleanly.
    pub fn interact_at_position(
        &self,
        player: &std::sync::Arc<crate::entity::player::Player>,
        item_stack: &mut ItemStack,
        click_offset: Option<Vector3<f64>>,
    ) -> bool {
        let allow_modify = player
            .abilities
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .allow_modify_world;
        if self.is_marker()
            || player.gamemode.load() == pumpkin_util::GameMode::Spectator
            || !allow_modify
        {
            return false;
        }

        let target_slot = {
            let equipment = self
                .living_entity
                .entity_equipment
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let candidate = if item_stack.is_empty() {
                if let Some(offset) = click_offset {
                    let clicked = self.get_clicked_slot_with_equipment(offset, &equipment);
                    (self.can_use_slot(&clicked)
                        && !self.is_slot_remove_disabled(&clicked)
                        && !equipment.get(&clicked).is_empty())
                    .then_some(clicked)
                } else {
                    [
                        EquipmentSlot::HEAD,
                        EquipmentSlot::CHEST,
                        EquipmentSlot::LEGS,
                        EquipmentSlot::FEET,
                        EquipmentSlot::MAIN_HAND,
                        EquipmentSlot::OFF_HAND,
                    ]
                    .into_iter()
                    .find(|slot| {
                        self.can_use_slot(slot)
                            && !self.is_slot_remove_disabled(slot)
                            && !equipment.get(slot).is_empty()
                    })
                }
            } else {
                let slot = item_stack
                    .get_data_component::<EquippableImpl>()
                    .map_or(EquipmentSlot::MAIN_HAND, |eq| eq.slot.clone());
                self.can_use_slot(&slot).then_some(slot)
            };

            candidate.filter(|slot| {
                if equipment.get(slot).is_empty() {
                    !item_stack.is_empty() && !self.is_slot_place_disabled(slot)
                } else {
                    !self.is_slot_remove_disabled(slot) && item_stack.item_count <= 1
                }
            })
        };

        let Some(slot) = target_slot else {
            return false;
        };

        let entity = self.get_entity();
        if let Some(server) = entity.world.load().server.upgrade()
            && let Some(event) = server.plugin_manager.fire_blocking_lazy(&server, || {
                crate::plugin::api::events::player::player_armor_stand_manipulate::PlayerArmorStandManipulateEvent {
                    player: std::sync::Arc::clone(player),
                    armor_stand_id: entity.entity_id,
                    slot: slot.get_slot_index() as u8,
                    cancelled: false,
                }
            })
            && event.cancelled
        {
            return false;
        }

        let (previous, new_equipped) = {
            let mut equipment = self
                .living_entity
                .entity_equipment
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if self.is_marker() || !self.can_use_slot(&slot) {
                return false;
            }
            let existing_is_empty = equipment.get(&slot).is_empty();
            if existing_is_empty {
                if item_stack.is_empty() || self.is_slot_place_disabled(&slot) {
                    return false;
                }
            } else if self.is_slot_remove_disabled(&slot) || item_stack.item_count > 1 {
                return false;
            }

            let new_equipped = if item_stack.is_empty() {
                ItemStack::EMPTY.clone()
            } else if player.is_creative() {
                item_stack.copy_with_count(1)
            } else {
                let taken = item_stack.copy_with_count(1);
                item_stack.decrement(1);
                taken
            };
            let previous = equipment.put(&slot, new_equipped.clone());
            (previous, new_equipped)
        };

        if !previous.is_empty() && item_stack.is_empty() {
            *item_stack = previous;
        } else if !previous.is_empty() && !player.is_creative() {
            entity
                .world
                .load()
                .drop_stack(&entity.block_pos.load(), previous);
        }

        let world = entity.world.load();
        if !new_equipped.is_empty() && !entity.is_silent() {
            let pos = entity.pos.load();
            if let Some(equip_sound) = new_equipped
                .get_data_component::<EquippableImpl>()
                .and_then(|eq| eq.equip_sound.as_ref())
            {
                world.play_sound_event(equip_sound, SoundCategory::Neutral, &pos);
            } else {
                world.play_sound(Sound::ItemArmorEquipGeneric, SoundCategory::Neutral, &pos);
            }
        }
        world.emit_game_event_with_context(
            GameEvent::Equip.name(),
            entity.pos.load(),
            &crate::world::game_event::GameEventContext::new(Some(player.as_ref()), None),
        );

        self.living_entity
            .send_equipment_changes(&[(slot, new_equipped)]);
        true
    }

    fn break_and_drop_items(&self) {
        let entity = self.get_entity();
        let mut armor_stand_item = ItemStack::new(1, &Item::ARMOR_STAND);
        if let Some(custom_name) = entity.custom_name.load().as_ref() {
            armor_stand_item.set_data_component(
                pumpkin_data::data_component_impl::CustomNameImpl {
                    name: custom_name.clone(),
                },
            );
        }
        entity
            .world
            .load()
            .drop_stack(&entity.block_pos.load(), armor_stand_item);

        self.on_break();
    }

    fn on_break(&self) {
        let entity = self.get_entity();
        let world = entity.world.load();
        world.play_sound(
            Sound::EntityArmorStandBreak,
            SoundCategory::Neutral,
            &entity.pos.load(),
        );

        let mut drops = Vec::new();
        {
            let mut equipment = self
                .living_entity
                .entity_equipment
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            for slot in [
                EquipmentSlot::MAIN_HAND,
                EquipmentSlot::OFF_HAND,
                EquipmentSlot::FEET,
                EquipmentSlot::LEGS,
                EquipmentSlot::CHEST,
                EquipmentSlot::HEAD,
            ] {
                let stack = equipment.put(&slot, ItemStack::EMPTY.clone());
                if !stack.is_empty() {
                    drops.push(stack);
                }
            }
        }
        let drop_pos = entity.block_pos.load();
        for stack in drops {
            world.drop_stack(&drop_pos, stack);
        }
    }

    /// Spawns break particles at the armor stand's position.
    fn spawn_break_particles(entity: &Entity) {
        let world = entity.world.load();
        let pos = entity.pos.load();
        let width = entity.width();
        let height = entity.height();

        // ArmorStand.showBreakingParticles
        world.spawn_block_particle(
            Vector3::new(pos.x, pos.y + f64::from(height) / 1.5, pos.z),
            Vector3::new(width / 4.0, height / 4.0, width / 4.0),
            0.05,
            10,
            Block::OAK_PLANKS.default_state.id.as_u16(),
        );
    }
}

impl EntityBase for ArmorStandEntity {
    fn ignore_explosion(
        &self,
        explosion: &crate::world::Explosion<'_>,
        world: &crate::world::World,
    ) -> bool {
        self.is_invisible() || !explosion.should_affect_blocklike_entities(world)
    }

    fn piston_push_reaction(&self) -> PistonBehavior {
        if self.is_marker() {
            PistonBehavior::Ignore
        } else {
            PistonBehavior::Normal
        }
    }

    fn can_hit(&self) -> bool {
        !self.get_entity().is_removed() && !self.is_marker()
    }

    fn can_be_seen_by_anyone(&self) -> bool {
        !self.is_invisible() && !self.is_marker()
    }

    fn write_custom_nbt(&self, nbt: &mut NbtCompound) {
        let disabled_slots = self.disabled_slots.load(Ordering::Relaxed);
        // ...

        nbt.put_bool("Invisible", self.is_invisible());
        nbt.put_bool("Small", self.is_small());
        nbt.put_bool("ShowArms", self.should_show_arms());
        nbt.put_int("DisabledSlots", disabled_slots);
        nbt.put_bool("NoBasePlate", !self.should_show_base_plate());
        if self.is_marker() {
            nbt.put_bool("Marker", true);
        }

        nbt.put("Pose", self.pack_rotation());
    }

    fn read_custom_nbt(&self, nbt: &NbtCompound) {
        let mut flags = 0u8;
        // ...

        if let Some(invisible) = nbt.get_bool("Invisible") {
            self.get_entity().set_invisible(invisible);
        }

        if let Some(small) = nbt.get_bool("Small")
            && small
        {
            flags |= ArmorStandFlags::Small as u8;
        }

        if let Some(show_arms) = nbt.get_bool("ShowArms")
            && show_arms
        {
            flags |= ArmorStandFlags::ShowArms as u8;
        }

        if let Some(disabled_slots) = nbt.get_int("DisabledSlots") {
            self.disabled_slots.store(disabled_slots, Ordering::Relaxed);
        }

        if let Some(no_base_plate) = nbt.get_bool("NoBasePlate")
            && no_base_plate
        {
            flags |= ArmorStandFlags::HideBasePlate as u8;
        }

        if let Some(marker) = nbt.get_bool("Marker")
            && marker
        {
            flags |= ArmorStandFlags::Marker as u8;
        }

        self.armor_stand_flags.store(flags, Ordering::Relaxed);
        self.get_entity()
            .set_synced_data(tracked_data::armor_stand::DATA_CLIENT_FLAGS, flags);
        self.update_dimensions();

        if let Some(pose_tag) = nbt.get("Pose") {
            let packed: PackedRotation = pose_tag.clone().into();
            self.unpack_rotation(&packed);
        }
    }

    fn init_data_tracker(&self) {
        let flags = self.armor_stand_flags.load(Ordering::Relaxed);
        self.get_entity()
            .set_synced_data(tracked_data::armor_stand::DATA_CLIENT_FLAGS, flags);
        let packed = self.pack_rotation();
        self.sync_pose_data(&packed);
    }

    fn get_entity(&self) -> &Entity {
        &self.living_entity.entity
    }

    fn get_living_entity(&self) -> Option<&LivingEntity> {
        Some(&self.living_entity)
    }

    fn kill(&self, _caller: &dyn EntityBase) {
        let entity = self.get_entity();
        let world = entity.world.load_full();
        let context = crate::world::game_event::GameEventContext::new(Some(self), None);
        if world.discard_entity(self) {
            world.emit_game_event_with_context(
                pumpkin_data::game_event::GameEvent::EntityDie.name(),
                entity.pos.load(),
                &context,
            );
        }
    }

    fn damage_with_context(
        &self,
        _caller: &dyn EntityBase,
        amount: f32,
        damage_type: DamageType,
        _position: Option<Vector3<f64>>,
        source: Option<&dyn EntityBase>,
        cause: Option<&dyn EntityBase>,
    ) -> bool {
        let entity = self.get_entity();
        if entity.is_removed() {
            return false;
        }

        let world = entity.world.load();

        let mob_griefing_gamerule = {
            let game_rules = &world.level_info.load().game_rules;
            game_rules.mob_griefing
        };

        // Vanilla: only mob attackers are stopped by `mobGriefing`.
        if !mob_griefing_gamerule && cause.is_some_and(|cause| cause.get_mob().is_some()) {
            return false;
        }

        if damage_type.has_tag(&tag::DamageType::MINECRAFT_BYPASSES_INVULNERABILITY) {
            super::kill_with_damage(self, &self.last_damage, cause);
            return false;
        }

        if entity.is_invulnerable_to(&damage_type, cause) || self.is_invisible() || self.is_marker()
        {
            return false;
        }

        if damage_type.has_tag(&tag::DamageType::MINECRAFT_IS_EXPLOSION) {
            self.on_break();
            super::kill_with_damage(self, &self.last_damage, cause);
            return false;
        }

        if damage_type.has_tag(&tag::DamageType::MINECRAFT_IGNITES_ARMOR_STANDS) {
            if entity.fire_ticks.load(Ordering::Relaxed) <= 0 {
                self.set_on_fire_for(5.0);
            }
            return false;
        }

        if damage_type.has_tag(&tag::DamageType::MINECRAFT_BURNS_ARMOR_STANDS) {
            let new_health = self.living_entity.health.load() - amount;
            if new_health <= 0.5 {
                self.on_break();
                super::kill_with_damage(self, &self.last_damage, cause);
                return true;
            }
            self.living_entity.health.store(new_health);
            return false;
        }

        let can_break = damage_type.has_tag(&tag::DamageType::MINECRAFT_CAN_BREAK_ARMOR_STAND);
        let always_kills =
            damage_type.has_tag(&tag::DamageType::MINECRAFT_ALWAYS_KILLS_ARMOR_STANDS);

        if !can_break && !always_kills {
            return false;
        }

        let attacker = cause.or(source);
        if let Some(attacker) = attacker
            && let Some(player) = attacker.get_player()
        {
            let allow_modify = player
                .abilities
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .allow_modify_world;
            if !allow_modify {
                return false;
            } else if player.is_creative() {
                Self::spawn_break_particles(entity);
                super::kill_with_damage(self, &self.last_damage, cause);
                return true;
            }
        }

        let time = world
            .level_time
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .query_gametime();

        if time - self.last_hit_time.load(Ordering::Relaxed) > 5 && !always_kills {
            world.send_entity_status(entity, EntityStatus::ArmorstandWobble, ActorEventID::None);
            world.play_sound(
                Sound::EntityArmorStandHit,
                SoundCategory::Neutral,
                &entity.block_pos.load().to_f64(),
            );
            world.emit_game_event_with_context(
                pumpkin_data::game_event::GameEvent::EntityDamage.name(),
                entity.pos.load(),
                &crate::world::game_event::GameEventContext::new(cause, None),
            );
            self.last_hit_time.store(time, Ordering::Relaxed);
        } else {
            Self::spawn_break_particles(entity);
            self.break_and_drop_items();
            super::kill_with_damage(self, &self.last_damage, cause);
        }

        true
    }

    fn interact(
        &self,
        player: &std::sync::Arc<crate::entity::player::Player>,
        item_stack: &mut ItemStack,
    ) -> bool {
        self.interact_at_position(player, item_stack, None)
    }

    fn interact_at(
        &self,
        player: &std::sync::Arc<crate::entity::player::Player>,
        item_stack: &mut ItemStack,
        click_offset: Vector3<f64>,
    ) -> Option<bool> {
        Some(self.interact_at_position(player, item_stack, Some(click_offset)))
    }

    fn get_gravity(&self) -> f64 {
        0.08
    }

    fn cast_any(&self) -> &dyn std::any::Any {
        self
    }
}

pub enum ArmorStandFlags {
    /// Small armor stand Flag
    Small = 1,
    /// Show arms Flag
    ShowArms = 4,
    /// Hide base plate fLag
    HideBasePlate = 8,
    /// Marker Flag
    Marker = 16,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::ai::test_support::world;
    use crate::entity::item::ItemEntity;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[tokio::test]
    async fn no_base_plate_nbt_round_trip() -> TestResult {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let stand = ArmorStandEntity::new(Entity::new(
            world.clone(),
            Vector3::new(0.5, 64.0, 0.5),
            &EntityType::ARMOR_STAND,
        ));
        assert!(stand.should_show_base_plate());

        // Missing NoBasePlate defaults to showing the base plate.
        stand.read_custom_nbt(&NbtCompound::new());
        assert!(stand.should_show_base_plate());

        // NoBasePlate = true hides the base plate and round-trips.
        stand.set_hide_base_plate(true);
        assert!(!stand.should_show_base_plate());
        let mut nbt = NbtCompound::new();
        stand.write_custom_nbt(&mut nbt);
        assert_eq!(nbt.get_bool("NoBasePlate"), Some(true));

        let restored = ArmorStandEntity::new(Entity::new(
            world.clone(),
            Vector3::new(0.5, 64.0, 0.5),
            &EntityType::ARMOR_STAND,
        ));
        restored.read_custom_nbt(&nbt);
        assert!(!restored.should_show_base_plate());

        // NoBasePlate = false shows the base plate and round-trips.
        restored.set_hide_base_plate(false);
        let mut nbt_visible = NbtCompound::new();
        restored.write_custom_nbt(&mut nbt_visible);
        assert_eq!(nbt_visible.get_bool("NoBasePlate"), Some(false));

        let restored_visible = ArmorStandEntity::new(Entity::new(
            world.clone(),
            Vector3::new(0.5, 64.0, 0.5),
            &EntityType::ARMOR_STAND,
        ));
        restored_visible.read_custom_nbt(&nbt_visible);
        assert!(restored_visible.should_show_base_plate());

        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn init_data_tracker_populates_flags_and_poses() -> TestResult {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let stand = ArmorStandEntity::new(Entity::new(
            world.clone(),
            Vector3::new(0.5, 64.0, 0.5),
            &EntityType::ARMOR_STAND,
        ));
        stand.set_small(true);
        stand.set_show_arms(true);
        stand.unpack_rotation(&PackedRotation {
            head: EulerAngle::new(10.0, 20.0, 30.0),
            ..PackedRotation::default()
        });
        stand.init_data_tracker();

        let bytes = stand
            .get_entity()
            .synched_data
            .get_non_default_values_for_version(
                &pumpkin_util::version::JavaMinecraftVersion::V_26_4,
            )
            .ok_or("expected non-default armor stand tracked data")?;

        // Parse serialized metadata entries: [index: u8, type_id: u8, payload...], terminated by 0xFF.
        let mut cursor = 0usize;
        let mut seen_ids = Vec::new();
        let mut client_flags = None;
        let mut head_pose = None;
        while cursor < bytes.len() && bytes[cursor] != 0xFF {
            let id = bytes[cursor];
            cursor += 1;
            let type_id = bytes[cursor];
            cursor += 1;
            seen_ids.push(id);
            if id == tracked_data::armor_stand::DATA_CLIENT_FLAGS.id.0 {
                assert_eq!(type_id, 0); // MetaDataType::BYTE
                client_flags = Some(bytes[cursor]);
                cursor += 1;
            } else {
                // MetaDataType::ROTATIONS: three big-endian f32 values.
                let x = f32::from_be_bytes([
                    bytes[cursor],
                    bytes[cursor + 1],
                    bytes[cursor + 2],
                    bytes[cursor + 3],
                ]);
                let y = f32::from_be_bytes([
                    bytes[cursor + 4],
                    bytes[cursor + 5],
                    bytes[cursor + 6],
                    bytes[cursor + 7],
                ]);
                let z = f32::from_be_bytes([
                    bytes[cursor + 8],
                    bytes[cursor + 9],
                    bytes[cursor + 10],
                    bytes[cursor + 11],
                ]);
                cursor += 12;
                if id == tracked_data::armor_stand::DATA_HEAD_POSE.id.0 {
                    head_pose = Some((x, y, z));
                }
            }
        }
        assert_eq!(
            client_flags,
            Some(ArmorStandFlags::Small as u8 | ArmorStandFlags::ShowArms as u8)
        );
        assert_eq!(head_pose, Some((10.0, 20.0, 30.0)));
        for expected in [
            tracked_data::armor_stand::DATA_CLIENT_FLAGS.id.0,
            tracked_data::armor_stand::DATA_HEAD_POSE.id.0,
            tracked_data::armor_stand::DATA_BODY_POSE.id.0,
            tracked_data::armor_stand::DATA_LEFT_ARM_POSE.id.0,
            tracked_data::armor_stand::DATA_RIGHT_ARM_POSE.id.0,
            tracked_data::armor_stand::DATA_LEFT_LEG_POSE.id.0,
            tracked_data::armor_stand::DATA_RIGHT_LEG_POSE.id.0,
        ] {
            assert!(
                seen_ids.contains(&expected),
                "missing armor stand tracked data id {expected}"
            );
        }

        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn breaking_armor_stand_drops_equipped_items_and_clears_slots() -> TestResult {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let stand = ArmorStandEntity::new(Entity::new(
            world.clone(),
            Vector3::new(0.5, 64.0, 0.5),
            &EntityType::ARMOR_STAND,
        ));
        stand
            .living_entity
            .entity_equipment
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .put(
                &EquipmentSlot::HEAD,
                ItemStack::new(1, &Item::DIAMOND_HELMET),
            );
        stand
            .living_entity
            .entity_equipment
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .put(
                &EquipmentSlot::MAIN_HAND,
                ItemStack::new(1, &Item::IRON_SWORD),
            );

        stand.break_and_drop_items();

        assert!(
            stand
                .living_entity
                .entity_equipment
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .is_empty()
        );

        let dropped_items: Vec<&'static Item> = world
            .entities
            .load_full()
            .iter()
            .filter_map(|e| e.cast_any().downcast_ref::<ItemEntity>())
            .map(|item| {
                item.get_item_stack()
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .item
            })
            .collect();
        assert!(dropped_items.contains(&&Item::ARMOR_STAND));
        assert!(dropped_items.contains(&&Item::DIAMOND_HELMET));
        assert!(dropped_items.contains(&&Item::IRON_SWORD));
        assert_eq!(dropped_items.len(), 3);

        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn disabled_slots_use_distinct_slot_indices() -> TestResult {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let stand = ArmorStandEntity::new(Entity::new(
            world.clone(),
            Vector3::new(0.5, 64.0, 0.5),
            &EntityType::ARMOR_STAND,
        ));
        stand.set_show_arms(true);

        let all_slots = [
            (EquipmentSlot::MAIN_HAND, 0),
            (EquipmentSlot::FEET, 1),
            (EquipmentSlot::LEGS, 2),
            (EquipmentSlot::CHEST, 3),
            (EquipmentSlot::HEAD, 4),
            (EquipmentSlot::OFF_HAND, 5),
        ];

        for (target_slot, expected_index) in &all_slots {
            assert_eq!(target_slot.get_slot_index(), *expected_index);
            stand.disabled_slots.store(0, Ordering::Relaxed);
            stand.set_slot_disabled(target_slot, true);
            assert_eq!(
                stand.disabled_slots.load(Ordering::Relaxed),
                1 << expected_index
            );

            for (other_slot, _) in &all_slots {
                let expected = other_slot == target_slot;
                assert_eq!(stand.is_slot_disabled(other_slot), expected);
                assert_eq!(stand.is_slot_remove_disabled(other_slot), expected);
                assert_eq!(stand.is_slot_place_disabled(other_slot), expected);
            }
        }

        // Hand slots are disabled when ShowArms is false regardless of DisabledSlots.
        stand.disabled_slots.store(0, Ordering::Relaxed);
        stand.set_show_arms(false);
        assert!(stand.is_slot_disabled(&EquipmentSlot::MAIN_HAND));
        assert!(stand.is_slot_disabled(&EquipmentSlot::OFF_HAND));
        assert!(!stand.is_slot_disabled(&EquipmentSlot::FEET));

        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn disabled_slots_tiers_control_all_remove_and_place() -> TestResult {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let stand = ArmorStandEntity::new(Entity::new(
            world.clone(),
            Vector3::new(0.5, 64.0, 0.5),
            &EntityType::ARMOR_STAND,
        ));
        stand.set_show_arms(true);

        let slot = EquipmentSlot::HEAD;
        let idx = slot.get_slot_index();

        // Tier 0 (1 << idx): disables all interactions.
        stand.disabled_slots.store(1 << idx, Ordering::Relaxed);
        assert!(stand.is_slot_disabled(&slot));
        assert!(stand.is_slot_remove_disabled(&slot));
        assert!(stand.is_slot_place_disabled(&slot));

        // Tier 1 (1 << (idx + 8)): disables removing/replacing existing item only.
        stand
            .disabled_slots
            .store(1 << (idx + 8), Ordering::Relaxed);
        assert!(!stand.is_slot_disabled(&slot));
        assert!(stand.is_slot_remove_disabled(&slot));
        assert!(!stand.is_slot_place_disabled(&slot));

        // Tier 2 (1 << (idx + 16)): disables placing into an empty slot only.
        stand
            .disabled_slots
            .store(1 << (idx + 16), Ordering::Relaxed);
        assert!(!stand.is_slot_disabled(&slot));
        assert!(!stand.is_slot_remove_disabled(&slot));
        assert!(stand.is_slot_place_disabled(&slot));

        // Other slots are unaffected.
        assert!(!stand.is_slot_place_disabled(&EquipmentSlot::CHEST));
        assert!(!stand.is_slot_remove_disabled(&EquipmentSlot::CHEST));

        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn clicked_slot_resolves_by_height_for_normal_and_small_stands() -> TestResult {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let stand = ArmorStandEntity::new(Entity::new(
            world.clone(),
            Vector3::new(0.5, 64.0, 0.5),
            &EntityType::ARMOR_STAND,
        ));
        {
            let mut equipment = stand
                .living_entity
                .entity_equipment
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            equipment.put(&EquipmentSlot::FEET, ItemStack::new(1, &Item::IRON_BOOTS));
            equipment.put(
                &EquipmentSlot::LEGS,
                ItemStack::new(1, &Item::IRON_LEGGINGS),
            );
            equipment.put(
                &EquipmentSlot::CHEST,
                ItemStack::new(1, &Item::IRON_CHESTPLATE),
            );
            equipment.put(&EquipmentSlot::HEAD, ItemStack::new(1, &Item::IRON_HELMET));
            equipment.put(&EquipmentSlot::OFF_HAND, ItemStack::new(1, &Item::SHIELD));
        }

        assert!(stand.get_clicked_slot(Vector3::new(0.0, 0.25, 0.0)) == EquipmentSlot::FEET);
        assert!(stand.get_clicked_slot(Vector3::new(0.0, 0.7, 0.0)) == EquipmentSlot::LEGS);
        assert!(stand.get_clicked_slot(Vector3::new(0.0, 1.3, 0.0)) == EquipmentSlot::CHEST);
        assert!(stand.get_clicked_slot(Vector3::new(0.0, 1.75, 0.0)) == EquipmentSlot::HEAD);
        // Below feet falls back to OFF_HAND when MAIN_HAND is empty.
        assert!(stand.get_clicked_slot(Vector3::new(0.0, 0.05, 0.0)) == EquipmentSlot::OFF_HAND);

        // Small stand (height 0.9875) doubles y before applying small-stand ranges:
        // FEET [0.1..0.9), LEGS [0.4..1.4), CHEST [1.2..1.9), HEAD >= 1.6 (above CHEST >= 1.9).
        stand.set_small(true);
        assert!(stand.get_clicked_slot(Vector3::new(0.0, 0.2, 0.0)) == EquipmentSlot::FEET);
        assert!(stand.get_clicked_slot(Vector3::new(0.0, 0.5, 0.0)) == EquipmentSlot::LEGS);
        assert!(stand.get_clicked_slot(Vector3::new(0.0, 0.7, 0.0)) == EquipmentSlot::CHEST);
        assert!(stand.get_clicked_slot(Vector3::new(0.0, 0.96, 0.0)) == EquipmentSlot::HEAD);

        world.level.shutdown().await;
        Ok(())
    }

    struct ManipulateEventHandler {
        calls: std::sync::Arc<std::sync::atomic::AtomicUsize>,
        last_slot: std::sync::Arc<std::sync::atomic::AtomicU8>,
        last_stand_id: std::sync::Arc<AtomicI32>,
        cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
    }

    impl
        crate::plugin::EventRwHandler<
            crate::plugin::api::events::player::PlayerArmorStandManipulateEvent,
        > for ManipulateEventHandler
    {
        fn handle<'a>(
            &'a self,
            _server: &'a std::sync::Arc<crate::server::Server>,
            event: &'a mut crate::plugin::api::events::player::PlayerArmorStandManipulateEvent,
        ) -> crate::plugin::BoxFuture<'a, ()> {
            self.calls.fetch_add(1, Ordering::Relaxed);
            self.last_slot.store(event.slot, Ordering::Relaxed);
            self.last_stand_id
                .store(event.armor_stand_id, Ordering::Relaxed);
            if self.cancel.load(Ordering::Relaxed) {
                event.cancelled = true;
            }
            Box::pin(async {})
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn interact_fires_manipulate_event_and_respects_cancellation() -> TestResult {
        use crate::entity::ai::test_support;
        use crate::plugin::EventPriority;
        use pumpkin_data::dimension::Dimension;
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, AtomicUsize};

        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Stander")?;

        let stand = ArmorStandEntity::new(Entity::new(
            world.clone(),
            Vector3::new(0.5, 64.0, 0.5),
            &EntityType::ARMOR_STAND,
        ));

        let calls = Arc::new(AtomicUsize::new(0));
        let last_slot = Arc::new(AtomicU8::new(u8::MAX));
        let last_stand_id = Arc::new(AtomicI32::new(-1));
        let cancel = Arc::new(AtomicBool::new(true));

        server.plugin_manager.register_blocking(
            Arc::new(ManipulateEventHandler {
                calls: calls.clone(),
                last_slot: last_slot.clone(),
                last_stand_id: last_stand_id.clone(),
                cancel: cancel.clone(),
            }),
            EventPriority::Normal,
            Some("test_armor_stand_manipulate".to_string()),
        );

        // Cancelled equip leaves stand empty and player stack intact.
        let mut helmet = ItemStack::new(1, &Item::DIAMOND_HELMET);
        assert!(!stand.interact_at_position(&player, &mut helmet, None));
        assert_eq!(calls.load(Ordering::Relaxed), 1);
        assert_eq!(
            last_slot.load(Ordering::Relaxed),
            EquipmentSlot::HEAD.get_slot_index() as u8
        );
        assert_eq!(
            last_stand_id.load(Ordering::Relaxed),
            stand.get_entity().entity_id
        );
        assert_eq!(helmet.item.id, Item::DIAMOND_HELMET.id);
        assert!(
            stand
                .living_entity
                .entity_equipment
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get(&EquipmentSlot::HEAD)
                .is_empty()
        );

        // Allowed equip places helmet on HEAD and empties player hand.
        cancel.store(false, Ordering::Relaxed);
        assert!(stand.interact_at_position(&player, &mut helmet, None));
        assert_eq!(calls.load(Ordering::Relaxed), 2);
        assert!(helmet.is_empty());
        assert_eq!(
            stand
                .living_entity
                .entity_equipment
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get(&EquipmentSlot::HEAD)
                .item
                .id,
            Item::DIAMOND_HELMET.id
        );

        // Clicking at head height with an empty hand removes the helmet back to player hand.
        let mut empty_hand = ItemStack::EMPTY.clone();
        assert!(stand.interact_at_position(
            &player,
            &mut empty_hand,
            Some(Vector3::new(0.0, 1.75, 0.0)),
        ));
        assert_eq!(calls.load(Ordering::Relaxed), 3);
        assert_eq!(empty_hand.item.id, Item::DIAMOND_HELMET.id);
        assert!(
            stand
                .living_entity
                .entity_equipment
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get(&EquipmentSlot::HEAD)
                .is_empty()
        );

        server.shutdown().await;
        Ok(())
    }
}
