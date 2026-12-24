use crate::{
    block::{OnEntityStepArgs, blocks::note::NoteBlock, entities::sculk_sensor::Sensor},
    entity::EntityBase,
    world::game_event::GameEventContext,
};
use pumpkin_data::{
    entity::EntityType,
    tag::{self, Taggable},
};
use pumpkin_protocol::{
    bedrock::client::{CLevelEvent, LevelEvent},
    codec::var_int::VarInt,
};
use pumpkin_util::random::RandomImpl;
use std::sync::{Arc, atomic::Ordering};

use crate::block::entities::calibrated_sculk_sensor::CalibratedSculkSensorBlockEntity;
use crate::block::entities::sculk_sensor::SculkSensorBlockEntity;
use crate::block::{
    BlockBehaviour, BlockMetadata, EmitsRedstonePowerArgs, GetComparatorOutputArgs,
    GetRedstonePowerArgs, GetStateForNeighborUpdateArgs, OnPlaceArgs, OnScheduledTickArgs,
    OnStateReplacedArgs, PathComputationType, PlacedArgs,
};
use crate::world::World;
use pumpkin_data::block_properties::{
    CalibratedSculkSensorLikeProperties, HorizontalFacing, SculkSensorLikeProperties,
    SculkSensorPhase,
};
use pumpkin_data::fluid::Fluid;
use pumpkin_data::game_event::GameEvent;
use pumpkin_data::sound::{Sound, SoundCategory};
use pumpkin_data::{Block, BlockDirection, BlockId, BlockState, BlockStateId};
use pumpkin_util::math::position::BlockPos;
use pumpkin_world::tick::TickPriority;
use pumpkin_world::world::BlockFlags;

pub struct SculkSensorBlock;

impl BlockMetadata for SculkSensorBlock {
    fn ids() -> Box<[BlockId]> {
        [BlockId::SCULK_SENSOR, BlockId::CALIBRATED_SCULK_SENSOR].into()
    }
}

const fn horizontal_facing_to_dir(facing: HorizontalFacing) -> BlockDirection {
    match facing {
        HorizontalFacing::North => BlockDirection::North,
        HorizontalFacing::South => BlockDirection::South,
        HorizontalFacing::West => BlockDirection::West,
        HorizontalFacing::East => BlockDirection::East,
    }
}

/// Vanilla `SculkSensorBlock.updateNeighbours`: notifies both the sensor's own cell
/// and the cell below it, which receives strong direct power downwards.
fn update_neighbors(world: &Arc<World>, pos: &BlockPos, block: &Block) {
    world.update_neighbors_at(pos, block, None);
    world.update_neighbors_at(&pos.down(), block, None);
}

/// Both sensor variants carry the same phase property under different types.
fn sculk_sensor_phase(block: &Block, state_id: BlockStateId) -> SculkSensorPhase {
    if block.id == BlockId::CALIBRATED_SCULK_SENSOR {
        CalibratedSculkSensorLikeProperties::from_state_id(state_id).sculk_sensor_phase
    } else {
        SculkSensorLikeProperties::from_state_id(state_id).sculk_sensor_phase
    }
}

/// Both sensor variants carry the same redstone power property under different types.
fn sculk_sensor_power(block: &Block, state_id: BlockStateId) -> u8 {
    if block.id == BlockId::CALIBRATED_SCULK_SENSOR {
        CalibratedSculkSensorLikeProperties::from_state_id(state_id).power
    } else {
        SculkSensorLikeProperties::from_state_id(state_id).power
    }
}

fn get_calibrated_sculk_sensor_input_strength(
    world: &World,
    pos: &BlockPos,
    facing: HorizontalFacing,
) -> u8 {
    let input_dir = horizontal_facing_to_dir(facing).opposite();
    let neighbor_pos = pos.offset(input_dir.to_offset());
    let (neighbor_block, neighbor_state) = world.get_block_and_state(&neighbor_pos);
    super::get_redstone_power(
        neighbor_block,
        neighbor_state,
        world,
        &neighbor_pos,
        input_dir,
    )
}

const ACTIVE_TICKS: u8 = 30;
const CALIBRATED_ACTIVE_TICKS: u8 = 10;
const COOLDOWN_TICKS: u8 = 10;
const RESONANCE_NOTES: [u16; 16] = [0, 0, 2, 4, 6, 7, 9, 10, 12, 14, 15, 18, 19, 21, 22, 24];
const RESONANCE_EVENTS: [GameEvent; 15] = [
    GameEvent::Resonate1,
    GameEvent::Resonate2,
    GameEvent::Resonate3,
    GameEvent::Resonate4,
    GameEvent::Resonate5,
    GameEvent::Resonate6,
    GameEvent::Resonate7,
    GameEvent::Resonate8,
    GameEvent::Resonate9,
    GameEvent::Resonate10,
    GameEvent::Resonate11,
    GameEvent::Resonate12,
    GameEvent::Resonate13,
    GameEvent::Resonate14,
    GameEvent::Resonate15,
];

fn with_phase(state: BlockStateId, phase: SculkSensorPhase, power: u8) -> BlockStateId {
    let block = state.to_block();
    if block.id == BlockId::CALIBRATED_SCULK_SENSOR {
        let mut props = CalibratedSculkSensorLikeProperties::from_state_id(state);
        props.sculk_sensor_phase = phase;
        props.power = power;
        props.to_state_id(block)
    } else {
        let mut props = SculkSensorLikeProperties::from_state_id(state);
        props.sculk_sensor_phase = phase;
        props.power = power;
        props.to_state_id(block)
    }
}

fn click(world: &World, pos: &BlockPos, active: bool) {
    let (sound, bedrock) = if active {
        (Sound::BlockSculkSensorClicking, "power.on.sculk_sensor")
    } else {
        (
            Sound::BlockSculkSensorClickingStop,
            "power.off.sculk_sensor",
        )
    };
    world.play_bedrock_level_sound(bedrock, &pos.to_centered_f64(), -1);
    let pitch = world
        .random
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .next_f32()
        * 0.2
        + 0.8;
    world.play_sound_fine(
        sound,
        SoundCategory::Blocks,
        &pos.to_centered_f64(),
        1.0,
        pitch,
    );
}

fn fire_block_receive_game_event(
    world: &Arc<World>,
    pos: BlockPos,
    game_event: GameEvent,
    source: Option<&Arc<dyn EntityBase>>,
) -> bool {
    let Some(server) = world.server.upgrade() else {
        return true;
    };
    if !server
        .plugin_manager
        .has_hot_event(crate::plugin::HotEvent::BlockReceiveGame)
    {
        return true;
    }
    server
        .plugin_manager
        .fire_blocking_lazy(&server, || {
            crate::plugin::api::events::block::block_receive_game::BlockReceiveGameEvent::new(
                pos,
                world.clone(),
                game_event.name().to_string(),
                source.cloned(),
            )
        })
        .is_none_or(|event| !event.cancelled)
}

fn emit_resonator_events(
    world: &Arc<World>,
    pos: &BlockPos,
    frequency: u8,
    source: Option<&Arc<dyn EntityBase>>,
    still_active: impl Fn() -> bool,
) -> bool {
    for direction in BlockDirection::all() {
        let neighbor = pos.offset(direction.to_offset());
        let (resonator, affected) = world.get_block_and_state(&neighbor);
        if resonator.has_tag(&tag::Block::MINECRAFT_VIBRATION_RESONATORS) {
            let index = usize::from(frequency);
            world.emit_game_event_with_context(
                RESONANCE_EVENTS[index - 1].name(),
                neighbor.to_centered_f64(),
                &GameEventContext::from_source(source, Some(affected)),
            );
            if !still_active() {
                return false;
            }
            let pitch = NoteBlock::get_note_pitch(RESONANCE_NOTES[index]);
            world.broadcast_to_chunk_bedrock(
                neighbor.chunk_position(),
                &CLevelEvent {
                    event_id: VarInt(LevelEvent::SoundAmethystResonate as i32),
                    position: neighbor.to_f64().to_f32_lossy(),
                    data: VarInt((pitch * 1000.0) as i32),
                },
            );
            world.play_sound_fine(
                Sound::BlockAmethystBlockResonate,
                SoundCategory::Blocks,
                &neighbor.to_centered_f64(),
                1.0,
                pitch,
            );
        }
    }
    true
}

impl SculkSensorBlock {
    pub(crate) fn can_receive(
        world: &World,
        pos: &BlockPos,
        state: BlockStateId,
        frequency: u8,
    ) -> bool {
        let block = state.to_block();
        if block.id == BlockId::CALIBRATED_SCULK_SENSOR {
            let props = CalibratedSculkSensorLikeProperties::from_state_id(state);
            let input = get_calibrated_sculk_sensor_input_strength(world, pos, props.facing);
            if input != 0 && input != frequency {
                return false;
            }
        }
        frequency != 0 && sculk_sensor_phase(block, state) == SculkSensorPhase::Inactive
    }

    pub(crate) fn activate<const CALIBRATED: bool>(
        world: &Arc<World>,
        sensor: &Sensor<CALIBRATED>,
        power: u8,
        frequency: u8,
        game_event: GameEvent,
        source: Option<&Arc<dyn EntityBase>>,
    ) {
        let pos = &sensor.position;
        let (block, state) = world.get_block_and_state_id(pos);
        let expected = if CALIBRATED {
            BlockId::CALIBRATED_SCULK_SENSOR
        } else {
            BlockId::SCULK_SENSOR
        };
        if block.id != expected || sculk_sensor_phase(block, state) != SculkSensorPhase::Inactive {
            return;
        }
        if !fire_block_receive_game_event(world, *pos, game_event, source) {
            return;
        }
        let next_power = if power > 0 {
            let Some(next) = super::fire_block_redstone_current_event(world, *pos, state, 0, power)
            else {
                return;
            };
            next
        } else {
            0
        };
        let active = with_phase(state, SculkSensorPhase::Active, next_power);
        let installed = || {
            world.get_live_block_entity(pos).is_some_and(|be| {
                be.as_any()
                    .downcast_ref::<Sensor<CALIBRATED>>()
                    .is_some_and(|current| std::ptr::eq(current, sensor))
            })
        };
        let active_phase = || {
            let current = world.get_block_state_id(pos);
            current.to_block() == block
                && sculk_sensor_phase(block, current) == SculkSensorPhase::Active
        };
        let still_active = || active_phase() && installed();
        if world
            .set_block_state_if(pos, active, BlockFlags::NOTIFY_ALL, |old| {
                if old != state || !installed() {
                    return false;
                }
                sensor
                    .last_vibration_frequency
                    .store(i32::from(frequency), Ordering::Relaxed);
                true
            })
            .is_none()
            || !active_phase()
        {
            return;
        }
        // The timer belongs to the committed phase even if a callback reloaded its entity.
        let duration = if CALIBRATED {
            CALIBRATED_ACTIVE_TICKS
        } else {
            ACTIVE_TICKS
        };
        world.schedule_block_tick(block, *pos, duration, TickPriority::Normal);
        // Redstone follows the committed phase even if physics reloaded the sensor NBT.
        update_neighbors(world, pos, block);
        if !still_active() {
            return;
        }
        if !emit_resonator_events(world, pos, frequency, source, still_active) {
            return;
        }
        world.emit_game_event_with_context(
            GameEvent::SculkSensorTendrilsClicking.name(),
            pos.to_centered_f64(),
            &GameEventContext::from_source(source, None),
        );
        if still_active() && !world.get_block_state(pos).is_waterlogged() {
            click(world, pos, true);
        }
    }
}

impl BlockBehaviour for SculkSensorBlock {
    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        if args.block.id == BlockId::CALIBRATED_SCULK_SENSOR {
            let mut props = CalibratedSculkSensorLikeProperties::default(args.block);
            props.facing = args.player.living_entity.entity.get_horizontal_facing();
            props.waterlogged = args.replacing.water_source();
            props.to_state_id(args.block)
        } else {
            let mut props = SculkSensorLikeProperties::default(args.block);
            props.waterlogged = args.replacing.water_source();
            props.to_state_id(args.block)
        }
    }

    fn get_state_for_neighbor_update(
        &self,
        args: GetStateForNeighborUpdateArgs<'_>,
    ) -> BlockStateId {
        let waterlogged = if args.block.id == BlockId::CALIBRATED_SCULK_SENSOR {
            CalibratedSculkSensorLikeProperties::from_state_id(args.state_id).waterlogged
        } else {
            SculkSensorLikeProperties::from_state_id(args.state_id).waterlogged
        };
        if waterlogged {
            args.world.schedule_fluid_tick(
                &Fluid::WATER,
                *args.position,
                pumpkin_data::fluid::Fluid::WATER.flow.tick_delay,
                TickPriority::Normal,
            );
        }
        args.state_id
    }

    fn on_entity_step(&self, args: OnEntityStepArgs<'_>) {
        if args.entity.get_entity().entity_type == &EntityType::WARDEN
            || sculk_sensor_phase(args.block, args.state.id) != SculkSensorPhase::Inactive
        {
            return;
        }
        if let Some(be) = args.world.get_block_entity(args.position) {
            if let Some(sensor) = be.as_any().downcast_ref::<SculkSensorBlockEntity>() {
                sensor.step(args.world, args.entity);
            } else if let Some(sensor) = be
                .as_any()
                .downcast_ref::<CalibratedSculkSensorBlockEntity>()
            {
                sensor.step(args.world, args.entity);
            }
        }
    }

    fn placed(&self, args: PlacedArgs<'_>) {
        if args.old_state_id.to_block() != args.block
            && !args
                .world
                .is_block_tick_scheduled(args.position, args.block)
        {
            let phase = sculk_sensor_phase(args.block, args.state_id);
            let reset = with_phase(args.state_id, phase, 0);
            if reset != args.state_id {
                args.world.set_block_state_if(
                    args.position,
                    reset,
                    BlockFlags::NOTIFY_LISTENERS | BlockFlags::FORCE_STATE,
                    |old| old == args.state_id,
                );
            }
        }
    }

    fn emits_redstone_power(&self, _args: EmitsRedstonePowerArgs<'_>) -> bool {
        true
    }

    fn get_weak_redstone_power(&self, args: GetRedstonePowerArgs<'_>) -> u8 {
        if args.block.id == BlockId::CALIBRATED_SCULK_SENSOR {
            let props = CalibratedSculkSensorLikeProperties::from_state_id(args.state.id);
            if args.direction == horizontal_facing_to_dir(props.facing) {
                0
            } else {
                props.power
            }
        } else {
            SculkSensorLikeProperties::from_state_id(args.state.id).power
        }
    }

    fn get_strong_redstone_power(&self, args: GetRedstonePowerArgs<'_>) -> u8 {
        // Vanilla SculkSensorBlock.getDirectSignal: Direction.UP ? getSignal(...) : 0
        if args.direction == BlockDirection::Up {
            self.get_weak_redstone_power(args)
        } else {
            0
        }
    }

    fn get_comparator_output(&self, args: GetComparatorOutputArgs<'_>) -> Option<u8> {
        // Vanilla reads the frequency only while the sensor is active.
        if sculk_sensor_phase(args.block, args.state.id) != SculkSensorPhase::Active {
            return Some(0);
        }

        let be = args.world.get_block_entity(args.position)?;
        let frequency = if let Some(sensor) = be.as_any().downcast_ref::<SculkSensorBlockEntity>() {
            &sensor.last_vibration_frequency
        } else {
            &be.as_any()
                .downcast_ref::<CalibratedSculkSensorBlockEntity>()?
                .last_vibration_frequency
        };
        Some(frequency.load(Ordering::Relaxed).clamp(0, 15) as u8)
    }

    fn on_scheduled_tick(&self, args: OnScheduledTickArgs<'_>) {
        let world = args.world;
        let pos = args.position;
        let state = world.get_block_state_id(pos);
        if state.to_block() != args.block {
            return;
        }
        let next = match sculk_sensor_phase(args.block, state) {
            SculkSensorPhase::Active => SculkSensorPhase::Cooldown,
            SculkSensorPhase::Cooldown => SculkSensorPhase::Inactive,
            SculkSensorPhase::Inactive => return,
        };
        let old_power = sculk_sensor_power(args.block, state);
        let next_power = if old_power > 0 {
            let Some(next_p) =
                super::fire_block_redstone_current_event(world, *pos, state, old_power, 0)
            else {
                return;
            };
            next_p
        } else {
            0
        };
        let updated = with_phase(state, next, next_power);
        let original = world.get_live_block_entity(pos);
        if world
            .set_block_state_if(pos, updated, BlockFlags::NOTIFY_ALL, |old| old == state)
            .is_none()
        {
            return;
        }
        let current = world.get_block_state_id(pos);
        if current.to_block() != args.block || sculk_sensor_phase(args.block, current) != next {
            return;
        }
        if next == SculkSensorPhase::Cooldown {
            world.schedule_block_tick(args.block, *pos, COOLDOWN_TICKS, TickPriority::Normal);
            update_neighbors(world, pos, args.block);
            return;
        }
        if original.is_some_and(|entity| {
            !world
                .get_live_block_entity(pos)
                .is_some_and(|live| Arc::ptr_eq(&entity, &live))
        }) {
            return;
        }
        if !world.get_block_state(pos).is_waterlogged() {
            click(world, pos, false);
        }
    }

    fn on_state_replaced(&self, args: OnStateReplacedArgs<'_>) {
        if sculk_sensor_phase(args.block, args.old_state_id) == SculkSensorPhase::Active {
            update_neighbors(args.world, args.position, args.block);
        }
    }

    fn is_pathfindable(&self, _state: &BlockState, _computation_type: PathComputationType) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sculk_sensor_strong_power_only_directed_downwards() {
        let block = &Block::SCULK_SENSOR;
        let mut props = SculkSensorLikeProperties::default(block);
        props.sculk_sensor_phase = SculkSensorPhase::Active;
        props.power = 12;
        let state = BlockState::from_id(props.to_state_id(block));
        let pos = BlockPos::new(0, 64, 0);

        // SAFETY: World is never dereferenced by get_strong_redstone_power or get_weak_redstone_power.
        let dummy_world: &World = unsafe { std::ptr::NonNull::dangling().as_ref() };

        let sensor = SculkSensorBlock;
        for dir in BlockDirection::all() {
            let strong = sensor.get_strong_redstone_power(GetRedstonePowerArgs {
                world: dummy_world,
                block,
                state,
                position: &pos,
                direction: dir,
            });
            if dir == BlockDirection::Up {
                assert_eq!(
                    strong, 12,
                    "Sculk sensor must emit strong power downwards (querying with Up)"
                );
            } else {
                assert_eq!(
                    strong, 0,
                    "Sculk sensor must not emit strong power in other directions"
                );
            }
        }
    }

    #[test]
    fn calibrated_sculk_sensor_directional_signal_excludes_input_face() {
        let block = &Block::CALIBRATED_SCULK_SENSOR;
        let mut props = CalibratedSculkSensorLikeProperties::default(block);
        props.sculk_sensor_phase = SculkSensorPhase::Active;
        props.power = 15;
        props.facing = HorizontalFacing::North;
        let state = BlockState::from_id(props.to_state_id(block));
        let pos = BlockPos::new(0, 64, 0);

        // SAFETY: World is never dereferenced by get_strong_redstone_power or get_weak_redstone_power.
        let dummy_world: &World = unsafe { std::ptr::NonNull::dangling().as_ref() };

        let sensor = SculkSensorBlock;
        // North is the calibration input face, so querying towards North must yield 0
        let north_power = sensor.get_weak_redstone_power(GetRedstonePowerArgs {
            world: dummy_world,
            block,
            state,
            position: &pos,
            direction: BlockDirection::North,
        });
        assert_eq!(
            north_power, 0,
            "Calibrated sculk sensor must not emit power back towards its input face"
        );

        // Other faces should receive the power
        let south_power = sensor.get_weak_redstone_power(GetRedstonePowerArgs {
            world: dummy_world,
            block,
            state,
            position: &pos,
            direction: BlockDirection::South,
        });
        assert_eq!(south_power, 15);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn sculk_sensor_receive_game_event_cancel_prevents_activation()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::ai::test_support;
        use crate::plugin::api::events::block::block_receive_game::BlockReceiveGameEvent;
        use crate::plugin::{BoxFuture, EventPriority, EventRwHandler, HotEvent};
        use crate::server::Server;
        use pumpkin_data::dimension::Dimension;
        use pumpkin_util::math::vector2::Vector2;
        use pumpkin_world::chunk::ChunkData;
        use std::sync::Mutex;

        struct ReceiveGameHandler {
            seen: Arc<Mutex<Vec<String>>>,
        }

        impl EventRwHandler<BlockReceiveGameEvent> for ReceiveGameHandler {
            fn handle<'a>(
                &'a self,
                _server: &'a Arc<Server>,
                event: &'a mut BlockReceiveGameEvent,
            ) -> BoxFuture<'a, ()> {
                self.seen
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .push(event.game_event.clone());
                event.cancelled = true;
                Box::pin(async {})
            }
        }

        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        world
            .level
            .loaded_chunks
            .insert(Vector2::new(0, 0), ChunkData::empty_sync(0, 0));

        let seen = Arc::new(Mutex::new(Vec::new()));
        server.plugin_manager.register_blocking(
            Arc::new(ReceiveGameHandler { seen: seen.clone() }),
            EventPriority::Normal,
            Some("test_sculk_receive_game".to_string()),
        );
        assert!(
            server
                .plugin_manager
                .has_hot_event(HotEvent::BlockReceiveGame)
        );

        let pos = BlockPos::new(8, 64, 8);
        world.set_block_state(
            &pos,
            Block::SCULK_SENSOR.default_state.id,
            BlockFlags::NOTIFY_ALL,
        );
        let sensor = SculkSensorBlockEntity::new(pos);
        SculkSensorBlock::activate(&world, &sensor, 15, 1, GameEvent::Step, None);
        assert_eq!(
            seen.lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .as_slice(),
            &[GameEvent::Step.name().to_string()]
        );
        assert_eq!(
            sculk_sensor_phase(&Block::SCULK_SENSOR, world.get_block_state_id(&pos)),
            SculkSensorPhase::Inactive
        );

        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn sculk_sensor_cooldown_fires_redstone_event_when_power_nonzero()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::entity::ai::test_support;
        use crate::plugin::api::events::block::block_redstone::BlockRedstoneEvent;
        use crate::plugin::{BoxFuture, EventPriority, EventRwHandler};
        use crate::server::Server;
        use pumpkin_data::dimension::Dimension;
        use pumpkin_util::math::vector2::Vector2;
        use pumpkin_world::chunk::ChunkData;
        use std::sync::Mutex;

        struct RedstoneLogHandler {
            transitions: Arc<Mutex<Vec<(i32, i32)>>>,
        }

        impl EventRwHandler<BlockRedstoneEvent> for RedstoneLogHandler {
            fn handle<'a>(
                &'a self,
                _server: &'a Arc<Server>,
                event: &'a mut BlockRedstoneEvent,
            ) -> BoxFuture<'a, ()> {
                self.transitions
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .push((event.old_current, event.new_current));
                Box::pin(async {})
            }
        }

        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        world
            .level
            .loaded_chunks
            .insert(Vector2::new(0, 0), ChunkData::empty_sync(0, 0));

        let transitions = Arc::new(Mutex::new(Vec::new()));
        server.plugin_manager.register_blocking(
            Arc::new(RedstoneLogHandler {
                transitions: transitions.clone(),
            }),
            EventPriority::Normal,
            Some("test_sculk_cooldown_redstone".to_string()),
        );
        let pos = BlockPos::new(8, 64, 8);
        let mut props = SculkSensorLikeProperties::default(&Block::SCULK_SENSOR);
        props.sculk_sensor_phase = SculkSensorPhase::Cooldown;
        props.power = 7;
        let cooldown_state = props.to_state_id(&Block::SCULK_SENSOR);
        // Place the inactive sensor first so `placed` does not reset our synthetic cooldown power.
        world.set_block_state(
            &pos,
            Block::SCULK_SENSOR.default_state.id,
            BlockFlags::NOTIFY_ALL,
        );
        world.set_block_state(&pos, cooldown_state, BlockFlags::NOTIFY_LISTENERS);

        SculkSensorBlock.on_scheduled_tick(OnScheduledTickArgs {
            world: &world,
            block: &Block::SCULK_SENSOR,
            state_id: cooldown_state,
            position: &pos,
        });
        assert_eq!(
            transitions
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .as_slice(),
            &[(7, 0)]
        );
        let final_props = SculkSensorLikeProperties::from_state_id(world.get_block_state_id(&pos));
        assert_eq!(final_props.sculk_sensor_phase, SculkSensorPhase::Inactive);
        assert_eq!(final_props.power, 0);

        world.level.shutdown().await;
        Ok(())
    }
}
