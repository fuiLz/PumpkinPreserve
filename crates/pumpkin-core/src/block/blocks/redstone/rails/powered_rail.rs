use pumpkin_data::BlockStateId;
use pumpkin_data::fluid::Fluid;
use pumpkin_macros::pumpkin_block;
use pumpkin_world::tick::TickPriority;
use pumpkin_world::world::BlockFlags;
use std::sync::Arc;

use crate::block::BlockBehaviour;
use crate::block::CanPlaceAtArgs;
use crate::block::GetStateForNeighborUpdateArgs;
use crate::block::OnNeighborUpdateArgs;
use crate::block::OnPlaceArgs;
use crate::block::OnStateReplacedArgs;
use crate::block::PlacedArgs;
use crate::entity::EntityBase;
use crate::world::World;
use pumpkin_data::Block;
use pumpkin_util::math::position::BlockPos;

use super::super::block_receives_redstone_power;
use super::RailProperties;
use super::common::{
    can_place_rail_at, compute_placed_rail_shape, rail_placement_is_valid,
    update_flanking_rails_shape,
};

/// Vanilla `PoweredRailBlock`, which backs both the powered rail and the activator rail. Power only
/// travels along rails of the same block.
#[pumpkin_block("minecraft:powered_rail", "minecraft:activator_rail")]
pub struct PoweredRailBlock;

impl BlockBehaviour for PoweredRailBlock {
    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        let mut rail_props = RailProperties::default(args.block);
        let player_facing = args.player.get_entity().get_horizontal_facing();

        rail_props.set_waterlogged(args.replacing.water_source());
        rail_props.set_straight_shape(compute_placed_rail_shape(
            args.world,
            args.position,
            player_facing,
        ));

        rail_props.to_state_id(args.block)
    }

    fn placed(&self, args: PlacedArgs<'_>) {
        update_flanking_rails_shape(args.world, args.block, args.state_id, args.position);
        self.update_powered_state(args.world, args.block, args.position);
    }

    fn get_state_for_neighbor_update(
        &self,
        args: GetStateForNeighborUpdateArgs<'_>,
    ) -> BlockStateId {
        if RailProperties::new(args.state_id, args.block).is_waterlogged() {
            args.world.schedule_fluid_tick(
                &Fluid::WATER,
                *args.position,
                pumpkin_data::fluid::Fluid::WATER.flow.tick_delay,
                TickPriority::Normal,
            );
        }
        args.state_id
    }

    fn on_neighbor_update(&self, args: OnNeighborUpdateArgs<'_>) {
        if !rail_placement_is_valid(args.world, args.block, args.position) {
            args.world
                .break_block(args.position, None, BlockFlags::NOTIFY_ALL);
            return;
        }

        self.update_powered_state(args.world, args.block, args.position);
    }

    fn on_state_replaced(&self, args: OnStateReplacedArgs<'_>) {
        if !args.moved {
            let rail_props = RailProperties::new(args.old_state_id, args.block);

            if rail_props.shape().is_ascending() {
                args.world
                    .update_neighbors_at(&args.position.up(), args.block, None);
            }

            args.world
                .update_neighbors_at(args.position, args.block, None);
            args.world
                .update_neighbors_at(&args.position.down(), args.block, None);
        }
    }

    fn can_place_at(&self, args: CanPlaceAtArgs<'_>) -> bool {
        can_place_rail_at(args.block_accessor, args.position)
    }
}

impl PoweredRailBlock {
    fn is_powered_by_other_rails(
        &self,
        world: &World,
        rail_block: &Block,
        pos: &BlockPos,
        state: &RailProperties,
        direction: bool,
        distance: u8,
    ) -> bool {
        if distance >= 8 {
            return false;
        }

        let mut x = pos.0.x;
        let mut y = pos.0.y;
        let mut z = pos.0.z;
        let mut check_down = true;
        let mut next_shape = state.shape();

        match next_shape {
            pumpkin_data::block_properties::RailShape::NorthSouth => {
                if direction {
                    z += 1;
                } else {
                    z -= 1;
                }
            }
            pumpkin_data::block_properties::RailShape::EastWest => {
                if direction {
                    x -= 1;
                } else {
                    x += 1;
                }
            }
            pumpkin_data::block_properties::RailShape::AscendingEast => {
                if direction {
                    x -= 1;
                } else {
                    x += 1;
                    y += 1;
                    check_down = false;
                }
                next_shape = pumpkin_data::block_properties::RailShape::EastWest;
            }
            pumpkin_data::block_properties::RailShape::AscendingWest => {
                if direction {
                    x -= 1;
                    y += 1;
                    check_down = false;
                } else {
                    x += 1;
                }
                next_shape = pumpkin_data::block_properties::RailShape::EastWest;
            }
            pumpkin_data::block_properties::RailShape::AscendingNorth => {
                if direction {
                    z += 1;
                } else {
                    z -= 1;
                    y += 1;
                    check_down = false;
                }
                next_shape = pumpkin_data::block_properties::RailShape::NorthSouth;
            }
            pumpkin_data::block_properties::RailShape::AscendingSouth => {
                if direction {
                    z += 1;
                    y += 1;
                    check_down = false;
                } else {
                    z -= 1;
                }
                next_shape = pumpkin_data::block_properties::RailShape::NorthSouth;
            }
            _ => return false,
        }

        if self.is_powered_at_position(
            world,
            rail_block,
            &BlockPos::new(x, y, z),
            direction,
            distance,
            next_shape,
        ) {
            return true;
        }

        check_down
            && self.is_powered_at_position(
                world,
                rail_block,
                &BlockPos::new(x, y - 1, z),
                direction,
                distance,
                next_shape,
            )
    }

    fn is_powered_at_position(
        &self,
        world: &World,
        rail_block: &Block,
        pos: &BlockPos,
        direction: bool,
        distance: u8,
        expected_shape: pumpkin_data::block_properties::RailShape,
    ) -> bool {
        let block = world.get_block(pos);
        if block != rail_block {
            return false;
        }

        let state_id = world.get_block_state_id(pos);
        let rail_props = RailProperties::new(state_id, block);
        let rail_shape = rail_props.shape();

        match expected_shape {
            pumpkin_data::block_properties::RailShape::EastWest => {
                if matches!(
                    rail_shape,
                    pumpkin_data::block_properties::RailShape::NorthSouth
                        | pumpkin_data::block_properties::RailShape::AscendingNorth
                        | pumpkin_data::block_properties::RailShape::AscendingSouth
                ) {
                    return false;
                }
            }
            pumpkin_data::block_properties::RailShape::NorthSouth => {
                if matches!(
                    rail_shape,
                    pumpkin_data::block_properties::RailShape::EastWest
                        | pumpkin_data::block_properties::RailShape::AscendingEast
                        | pumpkin_data::block_properties::RailShape::AscendingWest
                ) {
                    return false;
                }
            }
            _ => {}
        }

        if !rail_props.is_powered() {
            return false;
        }

        if block_receives_redstone_power(world, pos) {
            return true;
        }

        self.is_powered_by_other_rails(world, rail_block, pos, &rail_props, direction, distance + 1)
    }

    fn update_powered_state(&self, world: &Arc<World>, block: &Block, pos: &BlockPos) {
        let state_id = world.get_block_state_id(pos);
        let mut rail_props = RailProperties::new(state_id, block);
        let current_powered = rail_props.is_powered();

        let should_be_powered = block_receives_redstone_power(world, pos)
            || self.is_powered_by_other_rails(world, block, pos, &rail_props, true, 0)
            || self.is_powered_by_other_rails(world, block, pos, &rail_props, false, 0);

        if current_powered != should_be_powered {
            rail_props.set_powered(should_be_powered);
            world.set_block_state(pos, rail_props.to_state_id(block), BlockFlags::NOTIFY_ALL);

            world.update_neighbors_at(&pos.down(), block, None);

            if rail_props.shape().is_ascending() {
                world.update_neighbors_at(&pos.up(), block, None);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use pumpkin_data::{Block, block_properties::RailShapeStraight};
    use pumpkin_util::math::{position::BlockPos, vector2::Vector2};
    use pumpkin_world::{chunk::ChunkData, world::BlockFlags};

    use super::super::RailProperties;
    use crate::entity::ai::test_support;

    fn is_rail_powered(world: &crate::world::World, pos: &BlockPos) -> bool {
        let state_id = world.get_block_state_id(pos);
        RailProperties::new(state_id, &Block::POWERED_RAIL).is_powered()
    }

    /// MC-957: A line of powered rails fed by two overlapping power sources must keep rails within
    /// 8 blocks of the remaining source powered when one source is removed, and turn them all off
    /// when both sources are removed.
    #[tokio::test]
    async fn mc_957_powered_rail_multi_power_add_and_remove() {
        let dir = tempfile::tempdir().unwrap();
        let world = test_support::world(&dir);
        world
            .level
            .loaded_chunks
            .insert(Vector2::new(0, 0), ChunkData::empty_sync(0, 0));
        world
            .level
            .loaded_chunks
            .insert(Vector2::new(1, 0), ChunkData::empty_sync(1, 0));

        // Solid floor y=63 and 14 East-West powered rails at x=2..=15, y=64, z=4.
        let mut rail_props = RailProperties::default(&Block::POWERED_RAIL);
        rail_props.set_straight_shape(RailShapeStraight::EastWest);
        rail_props.set_powered(false);
        let unpowered_rail = rail_props.to_state_id(&Block::POWERED_RAIL);

        for x in 2..=15 {
            world.set_block_state(
                &BlockPos::new(x, 63, 4),
                Block::STONE.default_state.id,
                BlockFlags::FORCE_STATE,
            );
            world.set_block_state(
                &BlockPos::new(x, 64, 4),
                unpowered_rail,
                BlockFlags::FORCE_STATE,
            );
        }

        let source_a = BlockPos::new(2, 64, 5); // powers x=2 (reaches x=2..=10)
        let source_b = BlockPos::new(12, 64, 5); // powers x=12 (reaches x=4..=15)

        // Add source A: rails 2..=10 powered, 11..=15 unpowered.
        world.set_block_state(
            &source_a,
            Block::REDSTONE_BLOCK.default_state.id,
            BlockFlags::NOTIFY_ALL,
        );
        world.flush_block_updates();
        for x in 2..=10 {
            assert!(
                is_rail_powered(&world, &BlockPos::new(x, 64, 4)),
                "rail at x={x} should be powered by source A"
            );
        }
        for x in 11..=15 {
            assert!(
                !is_rail_powered(&world, &BlockPos::new(x, 64, 4)),
                "rail at x={x} should be unpowered beyond 8 blocks from source A"
            );
        }

        // Add source B: all rails 2..=15 powered (overlap on 4..=10).
        world.set_block_state(
            &source_b,
            Block::REDSTONE_BLOCK.default_state.id,
            BlockFlags::NOTIFY_ALL,
        );
        world.flush_block_updates();
        for x in 2..=15 {
            assert!(
                is_rail_powered(&world, &BlockPos::new(x, 64, 4)),
                "rail at x={x} should be powered with both sources A and B"
            );
        }

        // Remove source A: rails 2..=3 must turn off, while 4..=15 MUST stay powered by source B.
        world.set_block_state(
            &source_a,
            Block::AIR.default_state.id,
            BlockFlags::NOTIFY_ALL,
        );
        world.flush_block_updates();
        for x in 2..=3 {
            assert!(
                !is_rail_powered(&world, &BlockPos::new(x, 64, 4)),
                "rail at x={x} should turn off after removing source A"
            );
        }
        for x in 4..=15 {
            assert!(
                is_rail_powered(&world, &BlockPos::new(x, 64, 4)),
                "rail at x={x} must remain powered by source B after removing source A (MC-957)"
            );
        }

        // Remove source B: all rails 2..=15 must turn off.
        world.set_block_state(
            &source_b,
            Block::AIR.default_state.id,
            BlockFlags::NOTIFY_ALL,
        );
        world.flush_block_updates();
        for x in 2..=15 {
            assert!(
                !is_rail_powered(&world, &BlockPos::new(x, 64, 4)),
                "rail at x={x} should turn off after removing both sources"
            );
        }
    }
}
