# Paper-to-Pumpkin Plugin API Matrix

Status matrix tracking **functional equivalence** (API renaming allowed) for porting Paper/Bukkit plugins onto `PumpkinPreserve` without regressing server tick performance.

- **Dual-track model**: High-frequency/core plugins should prefer **Native Rust API** (`crates/pumpkin-core/src/plugin/api/`). General plugins can also target **Wasm/WIT `v0.2`** (`crates/pumpkin-plugin-wit/v0.2/`, `crates/pumpkin-wasm-host/`, `crates/pumpkin-plugin-api/`).
- **Zero-overhead rule**: Hot tick/redstone/physics/packet/entity events must be gated behind `HotEvent` (`crates/pumpkin-core/src/plugin/mod.rs`) and dispatched via `fire_blocking_lazy`.
- **Native ABI**: `PLUGIN_API_VERSION = 17` (includes `HotEvent` bitmask, lock-free `permission_provider` slot on `PluginManager`, `PluginScheduler`, and PDC helpers).

See [plugin-api-audit.md](plugin-api-audit.md) for the auto-generated event coverage report (`tools/audit_plugin_events.py` / `tools/audit-plugin-events.ps1`).

## 1. Admin, Permissions, Commands, Chat

| Capability (Paper equivalent) | Native status | Wasm/WIT v0.2 status | Notes / Gaps | Priority |
| :--- | :--- | :--- | :--- | :--- |
| Command tree & tab completion | Present (`command/`) | Present | Verify parity for dynamic plugin command registration and reload cleanup | P1 |
| Permission nodes & inheritance (LuckPerms-like) | Present (`PermissionManager` + `plugin/permissions.rs::PermissionProvider`) | Partial | Lock-free `ArcSwap` dynamic provider hook checked by `Player::has_permission_at_level` and `Context::player_has_permission`, auto-cleared on plugin unload | P0 |
| Formatted text (`Component` / MiniMessage-like) | Present (`TextComponent`) | Partial | Verify click/hover events and serializer coverage | P1 |
| Async chat event / cancellation / formatting | Present (`PlayerChatEvent` + `AsyncPlayerChatEvent`) | Present | `AsyncPlayerChatEvent` dispatched only when listeners exist; honors `cancelled`, `message`, `format` | P1 |
| Kick / Ban / Whitelist hooks | Present (`Player::kick`) | Present | Ensure high-level wrappers always fire events | P1 |

## 2. Claims, Grief Protection, Block & Redstone Events

| Capability (Paper equivalent) | Native status | Wasm/WIT v0.2 status | Notes / Gaps | Priority |
| :--- | :--- | :--- | :--- | :--- |
| `BlockBreakEvent` / `BlockPlaceEvent` | Present | Present | Verify cancellation leaves state & drops unchanged | P0 |
| `BlockMultiPlaceEvent` | Present (`block/placement.rs`) | Present | Fired pre-placement for beds, straw beds, doors, tall plants, tall seagrass, and small dripleaf (gated on `has_handlers`) | P1 |
| `BlockRedstoneEvent` | Fast-path wired (`HotEvent::BlockRedstone`) | Present | Wired across redstone blocks honoring `cancelled` and `new_current` | P0 |
| `BlockPhysicsEvent` | Fast-path wired (`HotEvent::BlockPhysics`) | Present | Guarded by `HotEvent` | P0 |
| `BlockPistonExtendEvent` / `BlockPistonRetractEvent` | Fast-path wired (`HotEvent::BlockPiston*`) | Present | Verify moved-block list & cancel semantics | P0 |
| `BlockReceiveGameEvent` | Fast-path wired (`HotEvent::BlockReceiveGame`) | Present | Gated in `sculk_sensor.rs::SculkSensorBlock::activate` via `fire_blocking_lazy` | P0 |
| `FluidLevelChangeEvent` / `BlockFromToEvent` | Fast-path wired (`HotEvent::FluidLevelChange`, `HotEvent::BlockFromTo`) | Present | Honors `cancelled` and mutable `new_state_id`; `World::fire_block_event` skips second state read & dispatch when no listener exists | P1 |
| `BlockFadeEvent` | Fast-path wired (`HotEvent::BlockFade`) | Present | Wired in `ice.rs::melt` and `snow.rs::random_tick` | P1 |
| `BlockExplodeEvent` / `EntityExplodeEvent` | Present | Present | Verify filtered block-list mutation matches claim plugins | P0 |
| `InventoryMoveItemEvent` | Fast-path wired (`HotEvent::InventoryMoveItem`) | Present | Guarded by `HotEvent` in hopper transfers | P1 |
| `EventPriority` ordering | Present | Present | Confirm deterministic ordering across Native + Wasm handlers | P0 |

## 3. Economy, Shop, GUI Menus, Item Metadata & PDC

| Capability (Paper equivalent) | Native status | Wasm/WIT v0.2 status | Notes / Gaps | Priority |
| :--- | :--- | :--- | :--- | :--- |
| Custom GUI menus (`InventoryHolder` + click/drag cancel) | Partial | Present | Verify click/drag cancel prevents ghost items on client | P0 |
| Item metadata (`ItemMeta` -> Data Components) | Present (Data Components) | Partial | Audit lore/custom name/custom model data/enchant helpers | P1 |
| `PersistentDataContainer` (item/entity/block entity/chunk) | Present (`plugin/pdc.rs`) | Gap | `NamespacedKey`, `PdcValue`, `PersistentDataContainer` (`"pumpkin_pdc"` root key) with full persisted host helpers: `read/write/update_item_pdc` (`minecraft:custom_data`), `read/write/update_entity_pdc` (`Entity::custom_data` -> `"data"`), `read/write/update_block_entity_pdc` (`World::custom_block_entity_data` -> `"PumpkinCustomData"` with lazy promotion), and `read/write/update_chunk_pdc` (`ChunkData::custom_data` -> `"PumpkinCustomData"` Anvil NBT) | P0 |
| Service registry (`ServicesManager` / Vault-like economy) | Present (`PluginManager::services` + `ServicePriority`) | Gap | Priority-ordered providers, fallback promotion on unregister/unload, `register_service_with_priority`, `unregister_service`, `get_service_by_type`, `list_services`, `get_service_owner`, and pre-mutation `ServiceRegisterEvent` / `ServiceUnregisterEvent` | P0 |

## 4. Gameplay, Minigames, Custom Mobs, Quests

| Capability (Paper equivalent) | Native status | Wasm/WIT v0.2 status | Notes / Gaps | Priority |
| :--- | :--- | :--- | :--- | :--- |
| Entity spawn/damage/death/target/combust/remove hooks | Present (`HotEvent::EntityRemove`, `HotEvent::EntityTargetLivingEntity`, `HotEvent::ArrowBodyCountChange`, `EntityCombustEvent`, `EntityCombustByBlockEvent`, `EntityCombustByEntityEvent`) | Present | Respect entity island parallel tick & `Goal::tick_reach`; `EntityCombustEvent` wired on `EntityBase` & `Player` honoring duration; `EntityCombustByBlockEvent` wired in fire/cauldron/lava; `EntityCombustByEntityEvent` wired in Ignite enchantment, lightning, zombie melee, flaming arrow, small fireball, and ender dragon | P1 |
| Hanging / entity interactions | Present (`HangingPlaceEvent`, `HangingBreakEvent`, `HangingBreakByEntityEvent`, `PlayerNameEntityEvent`, `PlayerArmorStandManipulateEvent`) | Present | Wired behind `has_handlers` / `fire_blocking_lazy` | P1 |
| Villager / mob / dragon / dialog / map / vault hooks | Present | Present | Wired: `BatToggleSleepEvent`, `EnderDragonChangePhaseEvent`, `EntitySpellCastEvent`, `ExpBottleEvent`, `PigZapEvent`, `SheepDyeWoolEvent` (evoker wololo), `SheepRegrowWoolEvent`, `VillagerAcquireTradeEvent`, `VillagerCareerChangeEvent`, `VillagerReplenishTradeEvent`, `DialogClearEvent`, `MapInitializeEvent`, `BlockDispenseLootEvent` (vault), `VaultDisplayItemEvent`, `EntityPortalEnterEvent`, `PlayerPortalEvent`, `PlayerPreLoginEvent` | P1 |
| Player attributes, effects, food, exp, gamemode | Present (check parity) | Partial | Audit missing events & mutation helpers | P1 |
| Scoreboard / BossBar / Title / ActionBar / TabList | Partial | Partial | Verify full Java `26.4.1` packet sync | P1 |
| World / dimension / teleport / respawn API | Present | Partial | Verify cross-dimension teleport event ordering | P1 |
| Custom recipes / loot table registration | Partial | Gap | Keep data-driven with `pumpkin-data` | P2 |

## 5. Performance, Anti-Cheat, Chunks & Schedulers

| Capability (Paper/Folia equivalent) | Native status | Wasm/WIT v0.2 status | Notes / Gaps | Priority |
| :--- | :--- | :--- | :--- | :--- |
| Sync global scheduler | Present (`crates/pumpkin-scheduler` + `crates/pumpkin-core/src/plugin/scheduler.rs`) | Gap | `PluginScheduler` (`TickScheduler<Arc<Server>>`) provides `run_task`, `run_task_later`, `run_task_timer`, cancellation handles (`PluginTaskHandle`), deterministic same-tick FIFO ordering, re-entrancy safety, panic isolation, and auto-cleanup on plugin unload | P0 |
| Region / entity-bound scheduler (Folia-like) | Gap / needs design | Gap | Avoid cross-island mutation races during parallel ticks | P1 |
| Async scheduler (Tokio) | Present | Partial | Enforce non-blocking contract & clean unload cancellation | P1 |
| `PacketReceivedEvent` / `PacketSentEvent` | Fast-path wired (`HotEvent::*Packet*`) | Present | Guarded with `HotEvent`; warn about re-entrancy & locking | P1 |
| `PlayerMoveEvent` | Fast-path wired (`HotEvent::PlayerMove`) | Present | Client-authoritative movement | P1 |

## Remaining Unwired Events (Skipped — Underlying Mechanic Missing or Context Unavailable)

Events left unreferenced intentionally instead of adding fake/dead triggers:

| Event | Reason skipped |
| :--- | :--- |
| `DialogShowEvent` | `command/commands/dialog.rs` constructs `DialogNBT`, while `DialogShowEvent.dialog` expects `Dialog` (no conversion helper) |
| `EntityPortalExitEvent` | Portal destination resolution runs asynchronously inside `queue_portal_teleport` without a single synchronous exit hook carrying `from_pos` + `to_pos` |
| `EntityTargetBlockEvent` | No unified mob block-targeting hook in `MobEntity` |
| `InventoryBlockStartEvent` | Generic event with no distinct vanilla block operation beyond furnace/brewing events already wired |
| `PlayerExpCooldownChangeEvent` | `Player` has no `take_xp_delay` / exp pickup cooldown field yet |
| `PlayerHideEntityEvent` | No per-player entity hide API exists in `pumpkin-core` |
| `PlayerShowEntityEvent` | No per-player entity show API exists in `pumpkin-core` |
| `SculkBloomEvent` | `SculkCatalystBlock` only clears `bloom = false` on tick; mob-death catalyst blooming is not yet implemented |
| `VillagerReputationChangeEvent` | `GossipContainer::add` takes `target: Uuid` without a `World`/entity ID or `Server` handle |

## Native vs Wasm Guidance

- **Prefer Native Rust** for: anti-cheat, claim/region protection subscribing to `BlockRedstoneEvent`/`BlockPhysicsEvent`/`BlockPiston*`/`FluidLevelChangeEvent`/`BlockFadeEvent`, high-frequency economy/combat hooks, packet filters, dynamic `PermissionProvider` plugins.
- **Wasm/WIT `v0.2` fits well** for: commands, GUIs, moderation workflows, quests, scheduled tasks, lower-frequency gameplay plugins.

## P0 User Plugin Checklist

> Fill in the first 2–5 specific Paper plugins to migrate so P0 API gaps can be prioritized precisely.
