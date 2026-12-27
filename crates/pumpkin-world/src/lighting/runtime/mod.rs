//! Runtime light engine: re-derives light around block changes in the running world.

use crate::chunk::ChunkData;
use crate::level::Level;
use crate::lighting::chunk_access::{ChunkCursor, VerticalInChunk};
use crossbeam::queue::SegQueue;
use pumpkin_config::lighting::LightingEngineConfig;
use pumpkin_data::BlockDirection;
use pumpkin_data::BlockStateId;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector2::Vector2;
use rustc_hash::{FxBuildHasher, FxHashMap, FxHashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

mod block;
mod sky;
#[cfg(test)]
mod tests;

/// One `drain_queued` slice per `ServerLevel.tick`. Vanilla `LightEngine.runLightUpdates`
/// empties the queues; `ThreadedLevelLightEngine` does that on the light thread.
/// Leftover is visible as delayed shadows after mining, placing, or a chunk-border sky refill.
const LIGHT_UPDATES_PER_PASS: i32 = 16_384;

/// Vanilla `LightEngine.MIN_QUEUE_SIZE`, what `blockNodesToCheck` trims back to.
const SEEN_RETAINED_CAPACITY: usize = 512;

/// Cap on how many unloaded neighbor chunks we retain deferred border re-checks for.
const MAX_PENDING_UNLOADED_CHUNKS: usize = 256;

/// A queued increase. Vanilla `LightEngine.QueueEntry` without the direction bits.
#[derive(Clone, Copy)]
struct Increase {
    level: u8,
    /// Vanilla `FLAG_INCREASE_FROM_EMISSION`: the cell's own emission, written when the entry
    /// is popped, so the decreases queued before it cannot zero it again.
    from_emission: bool,
}

/// A queued decrease. Mirrors vanilla `LightEngine.QueueEntry.FLAG_FROM_EMPTY_SHAPE`.
#[derive(Clone, Copy)]
struct Decrease {
    level: u8,
    /// Set on the initial hop from a changed block (`checkNode`) so a newly placed occluder
    /// does not block its own decrease from reaching cells it just cut off.
    from_empty_shape: bool,
}

/// One propagation step for a popped queue entry.
type Propagate<T> = fn(&DynamicLightEngine, &mut ChunkCursor, &BlockPos, T);

pub struct DynamicLightEngine {
    block_decrease: SegQueue<(BlockPos, Decrease)>,
    block_increase: SegQueue<(BlockPos, Increase)>,
    sky_decrease: SegQueue<(BlockPos, Decrease)>,
    sky_increase: SegQueue<(BlockPos, Increase)>,
    /// Positions whose light has to be re-derived. Vanilla `LightEngine.blockNodesToCheck`
    nodes_to_check: SegQueue<BlockPos>,
    /// Border positions inside chunks that were unloaded when a light propagation tried to
    /// cross into them. Re-queued into `nodes_to_check` once the target chunk loads.
    pending_unloaded_neighbors: Mutex<FxHashMap<Vector2<i32>, FxHashSet<BlockPos>>>,
    /// Fast-path flag: `false` when `pending_unloaded_neighbors` is empty, avoiding a mutex
    /// lock on every chunk load.
    has_pending_unloaded: AtomicBool,
    /// Rate-limits warning logs if `MAX_PENDING_UNLOADED_CHUNKS` is exceeded.
    warned_unloaded_cap: AtomicBool,
    /// Serialises the flood, and only the flood: two concurrent [`Self::drain_queued`]
    /// would ping-pong between the decrease and the increase loop and never settle.
    /// Holds [`Self::check_pending_nodes`]' set of seen positions, kept between drains so a
    /// drain does not allocate one.
    propagate_lock: Mutex<FxHashSet<BlockPos>>,
}

impl DynamicLightEngine {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            block_decrease: SegQueue::new(),
            block_increase: SegQueue::new(),
            sky_decrease: SegQueue::new(),
            sky_increase: SegQueue::new(),
            nodes_to_check: SegQueue::new(),
            pending_unloaded_neighbors: Mutex::new(FxHashMap::with_hasher(FxBuildHasher)),
            has_pending_unloaded: AtomicBool::new(false),
            warned_unloaded_cap: AtomicBool::new(false),
            propagate_lock: Mutex::new(FxHashSet::with_hasher(FxBuildHasher)),
        }
    }

    fn queues_empty(&self) -> bool {
        self.nodes_to_check.is_empty()
            && self.block_decrease.is_empty()
            && self.block_increase.is_empty()
            && self.sky_decrease.is_empty()
            && self.sky_increase.is_empty()
    }

    /// Vanilla `Level.setBlock` -> `LightEngine.checkBlock`: enqueue only, lock-free
    /// (see [`Self::propagate_lock`]). Flood is [`Self::drain_queued`].
    pub fn update_lighting_at(&self, pos: BlockPos) {
        self.nodes_to_check.push(pos);
    }

    /// Re-queues any cross-border light updates that hit `chunk_pos` while it was unloaded.
    pub fn on_chunk_loaded(&self, chunk_pos: Vector2<i32>) {
        if !self.has_pending_unloaded.load(Ordering::Acquire) {
            return;
        }
        let pending = {
            let mut map = self
                .pending_unloaded_neighbors
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let removed = map.remove(&chunk_pos);
            if map.is_empty() {
                self.has_pending_unloaded.store(false, Ordering::Release);
            }
            removed
        };
        if let Some(positions) = pending {
            for pos in positions {
                self.nodes_to_check.push(pos);
            }
        }
    }

    fn record_unloaded_neighbor(&self, chunk_pos: Vector2<i32>, pos: BlockPos) {
        let mut pending = self
            .pending_unloaded_neighbors
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if pending.len() >= MAX_PENDING_UNLOADED_CHUNKS && !pending.contains_key(&chunk_pos) {
            // Evict one arbitrary older entry instead of silently dropping newer active borders,
            // and log a one-time warning so operators know the cap was reached.
            if let Some(&evict_key) = pending.keys().next() {
                pending.remove(&evict_key);
            }
            if !self.warned_unloaded_cap.swap(true, Ordering::Relaxed) {
                tracing::warn!(
                    "DynamicLightEngine pending unloaded neighbor cap ({MAX_PENDING_UNLOADED_CHUNKS} chunks) reached; evicting oldest deferred chunk entries"
                );
            }
        }
        pending.entry(chunk_pos).or_default().insert(pos);
        self.has_pending_unloaded.store(true, Ordering::Release);
    }

    /// Re-derives the light at every position queued since the last drain, each one once.
    /// Budgeted like the flood passes. A bulk edit or sky refill can queue far more than
    /// one tick should re-derive in a single `World::tick`, so the rest carries over as
    /// leftover rather than being drained unconditionally.
    fn check_pending_nodes(
        &self,
        cursor: &mut ChunkCursor,
        budget: &mut i32,
        seen: &mut FxHashSet<BlockPos>,
    ) {
        let config = cursor.level.lighting_config;
        let has_skylight = cursor.level.world_gen.load().dimension().has_skylight;
        while *budget > 0 {
            let Some(pos) = self.nodes_to_check.pop() else {
                break;
            };
            if !seen.insert(pos) {
                continue;
            }
            *budget -= 1;
            match config {
                LightingEngineConfig::Default => {
                    // Block light needs its luminance, sky light its opacity, and nothing in
                    // between changes the block.
                    let state = cursor.block_state(&pos);
                    self.check_block_node(cursor, pos, state);
                    // Must run before the sky pass: it reads the cut height this may invalidate.
                    Self::refresh_sky_cut_after_change(cursor, &pos);
                    if has_skylight {
                        self.check_sky_node(cursor, pos, state);
                    }
                }
                // Pumpkin config, not vanilla: whole world fullbright / pitch black.
                LightingEngineConfig::Full | LightingEngineConfig::Dark => {
                    let level = if config == LightingEngineConfig::Full {
                        15
                    } else {
                        0
                    };
                    cursor.set_block_light(&pos, level);
                    Self::refresh_sky_cut_after_change(cursor, &pos);
                    cursor.set_sky_light(&pos, level);
                }
            }
        }
    }

    /// Vanilla `LightEngine.runLightUpdates`. One budgeted slice per tick so a sky
    /// refill into newly loaded chunks cannot dump the leftover onto the first `setBlock`.
    pub fn drain_queued(&self, level: &Arc<Level>) {
        if !self.queues_empty() {
            let mut seen = self
                .propagate_lock
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let mut budget = LIGHT_UPDATES_PER_PASS;
            // One cursor for the whole pass: consecutive queue entries almost always
            // sit in the same chunk, so the hit rate climbs well beyond what a single
            // operation on its own could reach.
            let mut cursor = ChunkCursor::new(level);
            self.check_pending_nodes(&mut cursor, &mut budget, &mut seen);
            // Vanilla trims `blockNodesToCheck` back to 512 after a burst.
            seen.clear();
            seen.shrink_to(SEEN_RETAINED_CAPACITY);
            self.drain_alternating(
                &mut cursor,
                &mut budget,
                (&self.block_decrease, Self::propagate_block_light_decrease),
                (&self.block_increase, Self::propagate_block_light_increase),
            );
            self.drain_alternating(
                &mut cursor,
                &mut budget,
                (&self.sky_decrease, Self::propagate_sky_light_decrease),
                (&self.sky_increase, Self::propagate_sky_light_increase),
            );
        }
    }

    /// Vanilla `LightEngine.propagateIncreases`: the level an increase spreads and the block it
    /// spreads from, or `None` when the cell has moved off the queued level since, so the entry
    /// is stale. A newer entry covers a cell that rose, and a cell a decrease zeroed has nothing
    /// left to spread.
    fn increase_source(
        cursor: &mut ChunkCursor,
        pos: &BlockPos,
        entry: Increase,
        block_light: bool,
    ) -> Option<(u8, BlockStateId)> {
        let (chunk, cell) = cursor.resolve(pos)?;
        let mut stored = if block_light {
            ChunkCursor::block_light_at(chunk, cell)?
        } else {
            ChunkCursor::sky_light_at(chunk, cell)
        };
        let state_id = ChunkCursor::state_id_at(chunk, cell);
        if entry.from_emission && stored < entry.level {
            // Vanilla drains every queue in one run, so its emitter is still there. The budget
            // can carry this entry into a later tick, after the emitter is gone.
            if crate::lighting::luminance_of(state_id) < entry.level {
                return None;
            }
            if !ChunkCursor::write_light_at(chunk, cell, entry.level, true) {
                return None;
            }
            stored = entry.level;
        }
        (stored == entry.level).then_some((stored, state_id))
    }

    /// Runs `visit` for the six neighbours of `pos` that sit in a loaded chunk.
    ///
    /// When a neighbour sits in an unloaded chunk, record it so that once that chunk loads
    /// [`Self::on_chunk_loaded`] re-queues it for light recomputation.
    fn for_each_neighbor(
        &self,
        cursor: &mut ChunkCursor,
        pos: &BlockPos,
        mut visit: impl FnMut(&ChunkData, VerticalInChunk, BlockPos, BlockDirection),
    ) {
        let source_chunk = pos.chunk_position();
        for dir in BlockDirection::all() {
            let neighbor_pos = pos.offset(dir.to_offset());
            if let Some((chunk, cell)) = cursor.resolve(&neighbor_pos) {
                visit(chunk, cell, neighbor_pos, dir);
            } else {
                let neighbor_chunk = neighbor_pos.chunk_position();
                if neighbor_chunk != source_chunk && cursor.chunk_at(neighbor_chunk).is_none() {
                    self.record_unloaded_neighbor(neighbor_chunk, neighbor_pos);
                }
            }
        }
    }

    /// Drains one queue until it runs dry or the budget is spent, and reports how many
    /// entries it processed.
    fn drain_queue<T>(
        &self,
        queue: &SegQueue<(BlockPos, T)>,
        cursor: &mut ChunkCursor,
        budget: &mut i32,
        propagate: Propagate<T>,
    ) -> i32 {
        let mut updates = 0;
        while *budget > 0 {
            let Some((pos, entry)) = queue.pop() else {
                break;
            };
            *budget -= 1;
            propagate(self, cursor, &pos, entry);
            updates += 1;
        }
        updates
    }

    /// Alternates a decrease and an increase queue until neither moves any more.
    fn drain_alternating<D, I>(
        &self,
        cursor: &mut ChunkCursor,
        budget: &mut i32,
        decrease: (&SegQueue<(BlockPos, D)>, Propagate<D>),
        increase: (&SegQueue<(BlockPos, I)>, Propagate<I>),
    ) {
        while *budget > 0 {
            let decreased = self.drain_queue(decrease.0, cursor, budget, decrease.1);
            let increased = self.drain_queue(increase.0, cursor, budget, increase.1);
            if decreased == 0 && increased == 0 {
                break;
            }
        }
    }

    // Public API for querying light levels. These methods are synchronous and may block if the
    // chunk is not loaded.

    pub fn get_block_light_level(&self, level: &Arc<Level>, position: &BlockPos) -> Option<u8> {
        ChunkCursor::new(level).block_light(position)
    }

    pub fn get_sky_light_level(&self, level: &Arc<Level>, position: &BlockPos) -> u8 {
        ChunkCursor::new(level).sky_light(position)
    }

    /// `Err` if the write cannot land (chunk not loaded or Y outside the
    /// chunk height).
    pub fn set_block_light_level(
        &self,
        level: &Arc<Level>,
        position: &BlockPos,
        light_level: u8,
    ) -> Result<(), String> {
        if ChunkCursor::new(level).set_block_light(position, light_level) {
            Ok(())
        } else {
            Err("chunk not loaded or Y outside chunk height".to_string())
        }
    }

    pub fn set_sky_light_level(
        &self,
        level: &Arc<Level>,
        position: &BlockPos,
        light_level: u8,
    ) -> Result<(), String> {
        if ChunkCursor::new(level).set_sky_light(position, light_level) {
            Ok(())
        } else {
            Err("chunk not loaded or Y outside chunk height".to_string())
        }
    }
}

impl Default for DynamicLightEngine {
    fn default() -> Self {
        Self::new()
    }
}
