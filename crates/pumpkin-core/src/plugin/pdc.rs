//! Lightweight, typed key-value metadata container (`PersistentDataContainer` equivalent).
//!
//! Provides a Paper/Bukkit-like typed storage contract keyed by validated [`NamespacedKey`]s
//! with [`NbtCompound`] round-tripping and host attachment helpers for items (`ItemStack`),
//! entities (`Entity`), block entities (`World` + `BlockPos`), and chunks (`ChunkData`).

use std::collections::{BTreeMap, HashMap};

use pumpkin_data::{
    data_component::DataComponent, data_component_impl::CustomDataImpl, item_stack::ItemStack,
};
use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};
use pumpkin_util::math::position::BlockPos;
use pumpkin_world::chunk::{ChunkData, io::Dirtiable};

use crate::{entity::Entity, world::World};

/// Validated `namespace:key` identifier for persistent plugin data.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NamespacedKey {
    full: String,
}

impl NamespacedKey {
    /// Creates a new [`NamespacedKey`] after validating namespace and key characters.
    ///
    /// Both segments must be non-empty and contain only lowercase ASCII letters, digits,
    /// `_`, `-`, or `.` (keys may also contain `/`).
    #[must_use]
    pub fn new(namespace: &str, key: &str) -> Option<Self> {
        if !is_valid_namespace(namespace) || !is_valid_key(key) {
            return None;
        }
        Some(Self {
            full: format!("{namespace}:{key}"),
        })
    }

    /// Parses an existing `namespace:key` string.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        let (namespace, key) = raw.split_once(':')?;
        Self::new(namespace, key)
    }

    /// Returns the `namespace:key` string representation.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.full
    }

    /// Returns the namespace segment.
    #[must_use]
    pub fn namespace(&self) -> &str {
        self.full
            .split_once(':')
            .map_or(self.full.as_str(), |(ns, _)| ns)
    }

    /// Returns the key segment.
    #[must_use]
    pub fn key(&self) -> &str {
        self.full.split_once(':').map_or("", |(_, k)| k)
    }
}

impl std::fmt::Display for NamespacedKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.full)
    }
}

fn is_valid_namespace(s: &str) -> bool {
    !s.is_empty()
        && s.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-' | b'.')
        })
}

fn is_valid_key(s: &str) -> bool {
    !s.is_empty()
        && s.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-' | b'.' | b'/')
        })
}

/// Typed value stored inside a [`PersistentDataContainer`].
#[derive(Debug, Clone, PartialEq)]
pub enum PdcValue {
    /// Stored in NBT as `NbtTag::Byte(0)` for `false` and `NbtTag::Byte(1)` for `true`.
    ///
    /// Because NBT has no dedicated boolean tag type, round-tripping through NBT decodes
    /// booleans as [`PdcValue::Byte`]; use [`PersistentDataContainer::get_bool`] to read
    /// both `Bool` and `Byte(0/1)` transparently.
    Bool(bool),
    Byte(i8),
    Short(i16),
    Int(i32),
    Long(i64),
    Float(f32),
    Double(f64),
    String(String),
    ByteArray(Vec<u8>),
    IntArray(Vec<i32>),
    LongArray(Vec<i64>),
    Compound(BTreeMap<String, Self>),
}

impl PdcValue {
    /// Converts this value into an [`NbtTag`].
    #[must_use]
    pub fn to_nbt_tag(&self) -> NbtTag {
        match self {
            Self::Bool(v) => NbtTag::Byte(i8::from(*v)),
            Self::Byte(v) => NbtTag::Byte(*v),
            Self::Short(v) => NbtTag::Short(*v),
            Self::Int(v) => NbtTag::Int(*v),
            Self::Long(v) => NbtTag::Long(*v),
            Self::Float(v) => NbtTag::Float(*v),
            Self::Double(v) => NbtTag::Double(*v),
            Self::String(v) => NbtTag::String(v.clone().into()),
            Self::ByteArray(v) => NbtTag::ByteArray(
                v.iter()
                    .map(|b| *b as i8)
                    .collect::<Vec<i8>>()
                    .into_boxed_slice(),
            ),
            Self::IntArray(v) => NbtTag::IntArray(v.clone()),
            Self::LongArray(v) => NbtTag::LongArray(v.clone()),
            Self::Compound(map) => {
                let mut compound = NbtCompound::new();
                for (k, v) in map {
                    compound.put(k, v.to_nbt_tag());
                }
                NbtTag::Compound(compound)
            }
        }
    }

    /// Converts an [`NbtTag`] into a [`PdcValue`], returning `None` for unsupported tag types.
    ///
    /// Note that NBT has no distinct boolean tag: values written from [`Self::Bool`] are
    /// encoded as `NbtTag::Byte(0)` / `NbtTag::Byte(1)` and decode back as [`Self::Byte`].
    /// Use [`PersistentDataContainer::get_bool`] when reading boolean entries after an NBT
    /// round-trip.
    #[must_use]
    pub fn from_nbt_tag(tag: &NbtTag) -> Option<Self> {
        match tag {
            NbtTag::Byte(v) => Some(Self::Byte(*v)),
            NbtTag::Short(v) => Some(Self::Short(*v)),
            NbtTag::Int(v) => Some(Self::Int(*v)),
            NbtTag::Long(v) => Some(Self::Long(*v)),
            NbtTag::Float(v) => Some(Self::Float(*v)),
            NbtTag::Double(v) => Some(Self::Double(*v)),
            NbtTag::String(v) => Some(Self::String(v.to_string())),
            NbtTag::ByteArray(v) => Some(Self::ByteArray(v.iter().map(|b| *b as u8).collect())),
            NbtTag::IntArray(v) => Some(Self::IntArray(v.clone())),
            NbtTag::LongArray(v) => Some(Self::LongArray(v.clone())),
            NbtTag::Compound(compound) => {
                let mut map = BTreeMap::new();
                for (k, v) in &compound.child_tags {
                    if let Some(val) = Self::from_nbt_tag(v) {
                        map.insert(k.as_ref().to_owned(), val);
                    }
                }
                Some(Self::Compound(map))
            }
            _ => None,
        }
    }
}

/// Typed key-value store analogous to Paper's `PersistentDataContainer`.
///
/// Reserved NBT root key when persisted on custom data compounds: `"pumpkin_pdc"`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PersistentDataContainer {
    entries: HashMap<String, PdcValue>,
}

impl PersistentDataContainer {
    /// NBT compound key reserved for plugin persistent data.
    pub const ROOT_NBT_KEY: &'static str = "pumpkin_pdc";

    #[must_use]
    pub fn new() -> Self {
        Self {
            entries: HashMap::new(),
        }
    }

    pub fn set(&mut self, key: &NamespacedKey, value: PdcValue) {
        self.entries.insert(key.as_str().to_owned(), value);
    }

    #[must_use]
    pub fn get(&self, key: &NamespacedKey) -> Option<&PdcValue> {
        self.entries.get(key.as_str())
    }

    #[must_use]
    pub fn get_string(&self, key: &NamespacedKey) -> Option<&str> {
        match self.get(key) {
            Some(PdcValue::String(s)) => Some(s.as_str()),
            _ => None,
        }
    }

    #[must_use]
    pub fn get_int(&self, key: &NamespacedKey) -> Option<i32> {
        match self.get(key) {
            Some(PdcValue::Int(v)) => Some(*v),
            _ => None,
        }
    }

    #[must_use]
    pub fn get_long(&self, key: &NamespacedKey) -> Option<i64> {
        match self.get(key) {
            Some(PdcValue::Long(v)) => Some(*v),
            _ => None,
        }
    }

    #[must_use]
    pub fn get_double(&self, key: &NamespacedKey) -> Option<f64> {
        match self.get(key) {
            Some(PdcValue::Double(v)) => Some(*v),
            _ => None,
        }
    }

    #[must_use]
    pub fn get_bool(&self, key: &NamespacedKey) -> Option<bool> {
        match self.get(key) {
            Some(PdcValue::Bool(v)) => Some(*v),
            Some(PdcValue::Byte(v)) => Some(*v != 0),
            _ => None,
        }
    }

    pub fn remove(&mut self, key: &NamespacedKey) -> Option<PdcValue> {
        self.entries.remove(key.as_str())
    }

    #[must_use]
    pub fn contains(&self, key: &NamespacedKey) -> bool {
        self.entries.contains_key(key.as_str())
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }

    /// Returns all stored keys in sorted order.
    #[must_use]
    pub fn keys(&self) -> Vec<String> {
        let mut keys: Vec<String> = self.entries.keys().cloned().collect();
        keys.sort();
        keys
    }

    /// Serializes all entries into a fresh [`NbtCompound`].
    #[must_use]
    pub fn to_nbt(&self) -> NbtCompound {
        let mut compound = NbtCompound::new();
        for (key, value) in &self.entries {
            compound.put(key, value.to_nbt_tag());
        }
        compound
    }

    /// Restores entries from an [`NbtCompound`], skipping invalid keys or unsupported tag types.
    #[must_use]
    pub fn from_nbt(compound: &NbtCompound) -> Self {
        let mut container = Self::new();
        for (key, tag) in &compound.child_tags {
            if NamespacedKey::parse(key.as_ref()).is_some()
                && let Some(value) = PdcValue::from_nbt_tag(tag)
            {
                container.entries.insert(key.as_ref().to_owned(), value);
            }
        }
        container
    }

    /// Reads a [`PersistentDataContainer`] stored under [`Self::ROOT_NBT_KEY`] inside `parent`.
    #[must_use]
    pub fn read_from_parent_nbt(parent: &NbtCompound) -> Self {
        parent
            .get_compound(Self::ROOT_NBT_KEY)
            .map(Self::from_nbt)
            .unwrap_or_default()
    }

    /// Writes this container into `parent` under [`Self::ROOT_NBT_KEY`], removing the key when empty.
    pub fn write_to_parent_nbt(&self, parent: &mut NbtCompound) {
        if self.is_empty() {
            parent.child_tags.remove(Self::ROOT_NBT_KEY);
        } else {
            parent.put_compound(Self::ROOT_NBT_KEY, self.to_nbt());
        }
    }
}

/// Reads the [`PersistentDataContainer`] attached to an [`ItemStack`]'s `minecraft:custom_data` component.
#[must_use]
pub fn read_item_pdc(stack: &ItemStack) -> PersistentDataContainer {
    if stack.is_empty() {
        return PersistentDataContainer::new();
    }
    stack
        .get_data_component::<CustomDataImpl>()
        .map(|custom| PersistentDataContainer::read_from_parent_nbt(&custom.data))
        .unwrap_or_default()
}

/// Writes `pdc` into an [`ItemStack`]'s `minecraft:custom_data` component without disturbing other keys.
pub fn write_item_pdc(stack: &mut ItemStack, pdc: &PersistentDataContainer) {
    if stack.is_empty() {
        return;
    }
    let mut data = stack
        .get_data_component::<CustomDataImpl>()
        .map(|custom| custom.data.clone())
        .unwrap_or_default();
    pdc.write_to_parent_nbt(&mut data);
    if data.is_empty() {
        stack.remove_data_component(DataComponent::CustomData);
    } else {
        stack.set_data_component(CustomDataImpl::new(data));
    }
}

/// Reads, mutates, and writes back an [`ItemStack`]'s [`PersistentDataContainer`].
pub fn update_item_pdc<R>(
    stack: &mut ItemStack,
    f: impl FnOnce(&mut PersistentDataContainer) -> R,
) -> R {
    let mut pdc = read_item_pdc(stack);
    let result = f(&mut pdc);
    write_item_pdc(stack, &pdc);
    result
}

/// Reads the [`PersistentDataContainer`] attached to an [`Entity`].
#[must_use]
pub fn read_entity_pdc(entity: &Entity) -> PersistentDataContainer {
    let custom_data = entity
        .custom_data
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    PersistentDataContainer::read_from_parent_nbt(&custom_data)
}

/// Writes `pdc` into an [`Entity`]'s persisted custom data compound.
pub fn write_entity_pdc(entity: &Entity, pdc: &PersistentDataContainer) {
    let mut custom_data = entity
        .custom_data
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    pdc.write_to_parent_nbt(&mut custom_data);
}

/// Reads, mutates, and writes back an [`Entity`]'s [`PersistentDataContainer`].
pub fn update_entity_pdc<R>(
    entity: &Entity,
    f: impl FnOnce(&mut PersistentDataContainer) -> R,
) -> R {
    let mut custom_data = entity
        .custom_data
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut pdc = PersistentDataContainer::read_from_parent_nbt(&custom_data);
    let result = f(&mut pdc);
    pdc.write_to_parent_nbt(&mut custom_data);
    result
}

/// Reads the [`PersistentDataContainer`] attached to a block entity position in `world`.
///
/// Promotes any lazily-loaded block entity at `pos` from its chunk's pending NBT first so
/// persisted `"PumpkinCustomData"` is visible immediately after chunk load or server restart.
#[must_use]
pub fn read_block_entity_pdc(world: &World, pos: &BlockPos) -> PersistentDataContainer {
    let _ = world.get_block_entity(pos);
    world
        .custom_block_entity_data
        .get(pos)
        .map(|entry| PersistentDataContainer::read_from_parent_nbt(entry.value()))
        .unwrap_or_default()
}

fn write_block_entity_pdc_in_map<S: std::hash::BuildHasher + Clone>(
    map: &dashmap::DashMap<BlockPos, NbtCompound, S>,
    pos: &BlockPos,
    pdc: &PersistentDataContainer,
) -> bool {
    match map.entry(*pos) {
        dashmap::mapref::entry::Entry::Occupied(mut occupied) => {
            pdc.write_to_parent_nbt(occupied.get_mut());
            if occupied.get().is_empty() {
                occupied.remove();
            }
            true
        }
        dashmap::mapref::entry::Entry::Vacant(vacant) => {
            if pdc.is_empty() {
                false
            } else {
                let mut compound = NbtCompound::new();
                pdc.write_to_parent_nbt(&mut compound);
                vacant.insert(compound);
                true
            }
        }
    }
}

fn update_block_entity_pdc_in_map<R, S: std::hash::BuildHasher + Clone>(
    map: &dashmap::DashMap<BlockPos, NbtCompound, S>,
    pos: &BlockPos,
    f: impl FnOnce(&mut PersistentDataContainer) -> R,
) -> (R, bool) {
    match map.entry(*pos) {
        dashmap::mapref::entry::Entry::Occupied(mut occupied) => {
            let mut pdc = PersistentDataContainer::read_from_parent_nbt(occupied.get());
            let result = f(&mut pdc);
            pdc.write_to_parent_nbt(occupied.get_mut());
            if occupied.get().is_empty() {
                occupied.remove();
            }
            (result, true)
        }
        dashmap::mapref::entry::Entry::Vacant(vacant) => {
            let mut pdc = PersistentDataContainer::new();
            let result = f(&mut pdc);
            if pdc.is_empty() {
                (result, false)
            } else {
                let mut compound = NbtCompound::new();
                pdc.write_to_parent_nbt(&mut compound);
                vacant.insert(compound);
                (result, true)
            }
        }
    }
}

/// Writes `pdc` to a block entity position in `world`, pruning empty entries cleanly,
/// and marks the containing loaded chunk dirty so the change is persisted on save.
///
/// Promotes any lazily-loaded block entity at `pos` first so writes are synced into the
/// chunk's block-entity NBT on save and never overwritten by a later lazy promotion.
pub fn write_block_entity_pdc(world: &World, pos: &BlockPos, pdc: &PersistentDataContainer) {
    let _ = world.get_block_entity(pos);
    if write_block_entity_pdc_in_map(&world.custom_block_entity_data, pos, pdc) {
        world.level.read_chunk_sync(&pos.chunk_position(), |chunk| {
            chunk.mark_dirty(true);
        });
    }
}

/// Atomically reads, mutates, and writes back a block entity's [`PersistentDataContainer`],
/// marking the containing loaded chunk dirty when modified.
///
/// Promotes any lazily-loaded block entity at `pos` first so pre-existing persisted keys
/// are preserved during read-modify-write updates.
pub fn update_block_entity_pdc<R>(
    world: &World,
    pos: &BlockPos,
    f: impl FnOnce(&mut PersistentDataContainer) -> R,
) -> R {
    let _ = world.get_block_entity(pos);
    let (result, modified) =
        update_block_entity_pdc_in_map(&world.custom_block_entity_data, pos, f);
    if modified {
        world.level.read_chunk_sync(&pos.chunk_position(), |chunk| {
            chunk.mark_dirty(true);
        });
    }
    result
}

/// Reads the [`PersistentDataContainer`] attached to a [`ChunkData`].
#[must_use]
pub fn read_chunk_pdc(chunk: &ChunkData) -> PersistentDataContainer {
    let custom_data = chunk
        .custom_data
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    PersistentDataContainer::read_from_parent_nbt(&custom_data)
}

/// Writes `pdc` to a [`ChunkData`] and marks the chunk dirty when modified so it is persisted on save.
pub fn write_chunk_pdc(chunk: &ChunkData, pdc: &PersistentDataContainer) {
    let mut custom_data = chunk
        .custom_data
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if pdc.is_empty()
        && !custom_data
            .child_tags
            .contains_key(PersistentDataContainer::ROOT_NBT_KEY)
    {
        return;
    }
    pdc.write_to_parent_nbt(&mut custom_data);
    drop(custom_data);
    chunk.mark_dirty(true);
}

/// Reads, mutates, and writes back a [`ChunkData`]'s [`PersistentDataContainer`].
pub fn update_chunk_pdc<R>(
    chunk: &ChunkData,
    f: impl FnOnce(&mut PersistentDataContainer) -> R,
) -> R {
    let mut custom_data = chunk
        .custom_data
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut pdc = PersistentDataContainer::read_from_parent_nbt(&custom_data);
    let result = f(&mut pdc);
    pdc.write_to_parent_nbt(&mut custom_data);
    drop(custom_data);
    chunk.mark_dirty(true);
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use pumpkin_data::item::Item;
    use pumpkin_nbt::{Nbt, deserializer::NbtReadHelperJava};
    use pumpkin_util::math::vector2::Vector2;
    use std::io::Cursor;

    fn nbt_binary_round_trip(compound: NbtCompound) -> NbtCompound {
        let bytes = Nbt::from(compound)
            .try_write()
            .expect("serialize NbtCompound to bytes");
        let mut cursor = Cursor::new(bytes.as_ref());
        let mut reader = NbtReadHelperJava::new(&mut cursor);
        Nbt::read(&mut reader)
            .expect("deserialize NbtCompound from bytes")
            .root_tag
    }

    #[test]
    fn namespaced_key_validation_and_parts() {
        let key = NamespacedKey::new("my_plugin", "stats/wins-1.0");
        assert!(key.is_some());
        if let Some(key) = key {
            assert_eq!(key.as_str(), "my_plugin:stats/wins-1.0");
            assert_eq!(key.namespace(), "my_plugin");
            assert_eq!(key.key(), "stats/wins-1.0");
            assert_eq!(key.to_string(), "my_plugin:stats/wins-1.0");
        }
        assert!(NamespacedKey::parse("plugin_a:nested/path/key").is_some());
        assert!(NamespacedKey::new("BadUpper", "k").is_none());
        assert!(NamespacedKey::new("ns", "BadKey").is_none());
        assert!(NamespacedKey::new("ns/slash", "k").is_none());
        assert!(NamespacedKey::new("ns", "space key").is_none());
        assert!(NamespacedKey::new("ns", "").is_none());
        assert!(NamespacedKey::new("", "k").is_none());
        assert!(NamespacedKey::parse("no_colon").is_none());
        assert!(NamespacedKey::parse("a:b:c").is_none());
    }

    #[test]
    fn pdc_all_value_variants_empty_overwrite_and_delete_semantics() {
        let mut pdc = PersistentDataContainer::new();
        let k_bool_true = NamespacedKey::new("test", "bool_true").unwrap();
        let k_bool_false = NamespacedKey::new("test", "bool_false").unwrap();
        let k_byte = NamespacedKey::new("test", "byte").unwrap();
        let k_short = NamespacedKey::new("test", "short").unwrap();
        let k_int = NamespacedKey::new("test", "int").unwrap();
        let k_long = NamespacedKey::new("test", "long").unwrap();
        let k_float = NamespacedKey::new("test", "float").unwrap();
        let k_double = NamespacedKey::new("test", "double").unwrap();
        let k_str = NamespacedKey::new("test", "str").unwrap();
        let k_empty_str = NamespacedKey::new("test", "empty_str").unwrap();
        let k_bytes = NamespacedKey::new("test", "bytes").unwrap();
        let k_empty_bytes = NamespacedKey::new("test", "empty_bytes").unwrap();
        let k_ints = NamespacedKey::new("test", "ints").unwrap();
        let k_longs = NamespacedKey::new("test", "longs").unwrap();
        let k_nested = NamespacedKey::new("test", "nested").unwrap();
        let k_temp = NamespacedKey::new("test", "temp").unwrap();

        let deep_leaf = BTreeMap::from([
            ("depth".to_owned(), PdcValue::Int(3)),
            ("label".to_owned(), PdcValue::String("leaf".to_owned())),
        ]);
        let mid_compound = BTreeMap::from([
            ("leaf".to_owned(), PdcValue::Compound(deep_leaf.clone())),
            ("empty".to_owned(), PdcValue::Compound(BTreeMap::new())),
        ]);
        let outer_compound = BTreeMap::from([
            ("mid".to_owned(), PdcValue::Compound(mid_compound)),
            ("ratio".to_owned(), PdcValue::Double(2.75)),
        ]);

        pdc.set(&k_bool_true, PdcValue::Bool(true));
        pdc.set(&k_bool_false, PdcValue::Bool(false));
        pdc.set(&k_byte, PdcValue::Byte(-12));
        pdc.set(&k_short, PdcValue::Short(1234));
        pdc.set(&k_int, PdcValue::Int(999));
        // Overwrite existing key
        pdc.set(&k_int, PdcValue::Int(-42_000));
        pdc.set(&k_long, PdcValue::Long(9_000_000_000_000));
        pdc.set(&k_float, PdcValue::Float(1.5));
        pdc.set(&k_double, PdcValue::Double(-3.25));
        pdc.set(&k_str, PdcValue::String("champion".to_owned()));
        pdc.set(&k_empty_str, PdcValue::String(String::new()));
        pdc.set(&k_bytes, PdcValue::ByteArray(vec![0, 1, 127, 255]));
        pdc.set(&k_empty_bytes, PdcValue::ByteArray(Vec::new()));
        pdc.set(&k_ints, PdcValue::IntArray(vec![-1, 0, 42]));
        pdc.set(&k_longs, PdcValue::LongArray(vec![i64::MIN, 0, i64::MAX]));
        pdc.set(&k_nested, PdcValue::Compound(outer_compound.clone()));

        // Insert and delete
        pdc.set(&k_temp, PdcValue::Int(7));
        assert!(pdc.contains(&k_temp));
        assert_eq!(pdc.remove(&k_temp), Some(PdcValue::Int(7)));
        assert!(!pdc.contains(&k_temp));
        assert_eq!(pdc.remove(&k_temp), None);

        // Keys are returned in deterministic sorted order
        let keys = pdc.keys();
        let mut sorted = keys.clone();
        sorted.sort();
        assert_eq!(keys, sorted);

        // Round-trip through full binary NBT
        let mut nbt = pdc.to_nbt();
        nbt.put("not_a_valid_key", NbtTag::Int(99));
        let wire_nbt = nbt_binary_round_trip(nbt);

        let restored = PersistentDataContainer::from_nbt(&wire_nbt);
        assert_eq!(restored.len(), 15);
        assert_eq!(restored.get_bool(&k_bool_true), Some(true));
        assert_eq!(restored.get_bool(&k_bool_false), Some(false));
        assert_eq!(restored.get(&k_byte), Some(&PdcValue::Byte(-12)));
        assert_eq!(restored.get(&k_short), Some(&PdcValue::Short(1234)));
        assert_eq!(restored.get_int(&k_int), Some(-42_000));
        assert_eq!(restored.get_long(&k_long), Some(9_000_000_000_000));
        assert_eq!(restored.get(&k_float), Some(&PdcValue::Float(1.5)));
        assert_eq!(restored.get_double(&k_double), Some(-3.25));
        assert_eq!(restored.get_string(&k_str), Some("champion"));
        assert_eq!(restored.get_string(&k_empty_str), Some(""));
        assert_eq!(
            restored.get(&k_bytes),
            Some(&PdcValue::ByteArray(vec![0, 1, 127, 255]))
        );
        assert_eq!(
            restored.get(&k_empty_bytes),
            Some(&PdcValue::ByteArray(Vec::new()))
        );
        assert_eq!(
            restored.get(&k_ints),
            Some(&PdcValue::IntArray(vec![-1, 0, 42]))
        );
        assert_eq!(
            restored.get(&k_longs),
            Some(&PdcValue::LongArray(vec![i64::MIN, 0, i64::MAX]))
        );
        assert_eq!(
            restored.get(&k_nested),
            Some(&PdcValue::Compound(outer_compound))
        );

        let mut cleared = restored;
        cleared.clear();
        assert!(cleared.is_empty());
        assert_eq!(cleared.len(), 0);
    }

    #[test]
    fn item_stack_pdc_preserves_custom_data_cleans_up_empty_and_round_trips() {
        let key = NamespacedKey::new("rpg", "soulbound").unwrap();
        let tier = NamespacedKey::new("rpg", "tier").unwrap();

        let mut stack = ItemStack::new(1, &Item::DIAMOND_SWORD);

        // Pre-populate unrelated custom_data key
        let mut custom = NbtCompound::new();
        custom.put_string("vanilla_marker", "keep_me".to_string());
        stack.set_data_component(CustomDataImpl::new(custom));

        update_item_pdc(&mut stack, |pdc| {
            pdc.set(&key, PdcValue::Bool(true));
            pdc.set(&tier, PdcValue::Int(5));
        });

        let read_back = read_item_pdc(&stack);
        assert_eq!(read_back.get_bool(&key), Some(true));
        assert_eq!(read_back.get_int(&tier), Some(5));

        // Verify unrelated custom_data key was preserved and survives binary NBT round-trip
        let custom_comp = stack
            .get_data_component::<CustomDataImpl>()
            .expect("CustomData component should exist");
        assert_eq!(
            custom_comp.data.get_string("vanilla_marker"),
            Some("keep_me")
        );
        let round_tripped_custom = nbt_binary_round_trip(custom_comp.data.clone());
        let mut restored_stack = ItemStack::new(1, &Item::DIAMOND_SWORD);
        restored_stack.set_data_component(CustomDataImpl::new(round_tripped_custom));
        let restored_pdc = read_item_pdc(&restored_stack);
        assert_eq!(restored_pdc.get_bool(&key), Some(true));
        assert_eq!(restored_pdc.get_int(&tier), Some(5));

        // Clearing PDC removes `pumpkin_pdc` while keeping unrelated key
        write_item_pdc(&mut stack, &PersistentDataContainer::new());
        let remaining = stack
            .get_data_component::<CustomDataImpl>()
            .expect("CustomData should remain while unrelated keys exist");
        assert_eq!(remaining.data.get_string("vanilla_marker"), Some("keep_me"));
        assert!(
            remaining
                .data
                .get_compound(PersistentDataContainer::ROOT_NBT_KEY)
                .is_none()
        );

        // Removing both unrelated keys and PDC removes the CustomData component completely
        let mut plain_stack = ItemStack::new(1, &Item::DIAMOND_SWORD);
        update_item_pdc(&mut plain_stack, |pdc| {
            pdc.set(&tier, PdcValue::Int(2));
        });
        assert!(plain_stack.get_data_component::<CustomDataImpl>().is_some());
        update_item_pdc(&mut plain_stack, |pdc| {
            pdc.clear();
        });
        assert!(plain_stack.get_data_component::<CustomDataImpl>().is_none());

        // Empty stack is a safe no-op
        let mut empty = ItemStack::EMPTY.clone();
        write_item_pdc(&mut empty, &read_back);
        assert!(read_item_pdc(&empty).is_empty());
    }

    #[test]
    fn chunk_data_pdc_marks_dirty_and_survives_anvil_nbt_round_trip() {
        let key_owner = NamespacedKey::new("claims", "owner_uuid").unwrap();
        let key_tax = NamespacedKey::new("claims", "tax_level").unwrap();

        let chunk = ChunkData::empty(3, -5);
        assert!(!chunk.is_dirty());

        update_chunk_pdc(&chunk, |pdc| {
            pdc.set(
                &key_owner,
                PdcValue::String("00000000-0000-0000-0000-000000000001".to_owned()),
            );
            pdc.set(&key_tax, PdcValue::Int(12));
        });
        assert!(chunk.is_dirty(), "writing chunk PDC must mark chunk dirty");

        let bytes = chunk
            .internal_to_bytes()
            .expect("serialize ChunkData to Anvil NBT bytes");
        let reloaded = ChunkData::internal_from_bytes(&bytes, Vector2::new(3, -5))
            .expect("deserialize ChunkData from Anvil NBT bytes");

        let reloaded_pdc = read_chunk_pdc(&reloaded);
        assert_eq!(
            reloaded_pdc.get_string(&key_owner),
            Some("00000000-0000-0000-0000-000000000001")
        );
        assert_eq!(reloaded_pdc.get_int(&key_tax), Some(12));

        // Clearing chunk PDC marks dirty and removes persisted entries on next save
        reloaded.mark_dirty(false);
        write_chunk_pdc(&reloaded, &PersistentDataContainer::new());
        assert!(reloaded.is_dirty());
        let bytes_cleared = reloaded
            .internal_to_bytes()
            .expect("serialize cleared ChunkData");
        let reloaded_cleared = ChunkData::internal_from_bytes(&bytes_cleared, Vector2::new(3, -5))
            .expect("deserialize cleared ChunkData");
        assert!(read_chunk_pdc(&reloaded_cleared).is_empty());
    }

    #[test]
    fn entity_and_block_entity_parent_nbt_round_trip_preserves_all_data() {
        let k_boss = NamespacedKey::new("dungeon", "boss_id").unwrap();
        let k_hp = NamespacedKey::new("dungeon", "phase_hp").unwrap();
        let k_chest = NamespacedKey::new("loot", "table_version").unwrap();

        // Simulate Entity NBT (`PumpkinCustomData` nested inside entity root compound)
        let mut entity_nbt = NbtCompound::new();
        entity_nbt.put_string("id", "minecraft:zombie".to_string());
        let mut entity_custom = NbtCompound::new();
        entity_custom.put_int("other_mod_flag", 1);
        let mut entity_pdc = PersistentDataContainer::new();
        entity_pdc.set(&k_boss, PdcValue::String("warden_prime".to_owned()));
        entity_pdc.set(&k_hp, PdcValue::Long(50_000));
        entity_pdc.write_to_parent_nbt(&mut entity_custom);
        entity_nbt.put_compound("PumpkinCustomData", entity_custom);

        let restored_entity_nbt = nbt_binary_round_trip(entity_nbt);
        assert_eq!(restored_entity_nbt.get_string("id"), Some("minecraft:zombie"));
        let restored_entity_custom = restored_entity_nbt
            .get_compound("PumpkinCustomData")
            .expect("Entity PumpkinCustomData must survive restart");
        assert_eq!(restored_entity_custom.get_int("other_mod_flag"), Some(1));
        let restored_entity_pdc =
            PersistentDataContainer::read_from_parent_nbt(restored_entity_custom);
        assert_eq!(
            restored_entity_pdc.get_string(&k_boss),
            Some("warden_prime")
        );
        assert_eq!(restored_entity_pdc.get_long(&k_hp), Some(50_000));

        // Simulate BlockEntity NBT (`PumpkinCustomData` nested inside block entity root compound)
        let mut be_nbt = NbtCompound::new();
        be_nbt.put_string("id", "minecraft:chest".to_string());
        be_nbt.put_int("x", 10);
        be_nbt.put_int("y", 64);
        be_nbt.put_int("z", -20);
        let mut be_custom = NbtCompound::new();
        let mut be_pdc = PersistentDataContainer::new();
        be_pdc.set(&k_chest, PdcValue::Int(4));
        be_pdc.write_to_parent_nbt(&mut be_custom);
        be_nbt.put_compound("PumpkinCustomData", be_custom);

        let restored_be_nbt = nbt_binary_round_trip(be_nbt);
        assert_eq!(restored_be_nbt.get_string("id"), Some("minecraft:chest"));
        let restored_be_custom = restored_be_nbt
            .get_compound("PumpkinCustomData")
            .expect("BlockEntity PumpkinCustomData must survive restart");
        let restored_be_pdc = PersistentDataContainer::read_from_parent_nbt(restored_be_custom);
        assert_eq!(restored_be_pdc.get_int(&k_chest), Some(4));
    }

    #[test]
    fn block_entity_pdc_map_update_is_atomic_and_prunes_empty_entries() {
        use dashmap::DashMap;
        use rustc_hash::FxBuildHasher;
        use std::sync::Arc;
        use std::thread;

        let map: Arc<DashMap<BlockPos, NbtCompound, FxBuildHasher>> = Arc::new(DashMap::default());
        let pos = BlockPos::new(12, 64, -8);
        let k_counter = NamespacedKey::new("test", "counter").expect("valid namespaced key");

        // Writing an empty PDC to a vacant position is a no-op and does not insert an entry.
        assert!(!write_block_entity_pdc_in_map(
            &map,
            &pos,
            &PersistentDataContainer::new(),
        ));
        assert!(!map.contains_key(&pos));

        // Concurrent atomic read-modify-write increments must not lose updates.
        let threads = 4usize;
        let increments_per_thread = 100i32;
        let mut handles = Vec::with_capacity(threads);
        for _ in 0..threads {
            let map = Arc::clone(&map);
            let key = k_counter.clone();
            handles.push(thread::spawn(move || {
                for _ in 0..increments_per_thread {
                    let (_, modified) = update_block_entity_pdc_in_map(&map, &pos, |pdc| {
                        let next = pdc.get_int(&key).unwrap_or(0) + 1;
                        pdc.set(&key, PdcValue::Int(next));
                    });
                    assert!(modified);
                }
            }));
        }
        for handle in handles {
            handle.join().expect("worker thread should not panic");
        }

        let final_pdc = map
            .get(&pos)
            .map(|entry| PersistentDataContainer::read_from_parent_nbt(entry.value()))
            .expect("entry should exist after updates");
        assert_eq!(final_pdc.get_int(&k_counter), Some(400));

        // Clearing PDC while unrelated keys exist preserves the compound and unrelated key.
        if let Some(mut entry) = map.get_mut(&pos) {
            entry.value_mut().put_int("unrelated", 7);
        }
        assert!(write_block_entity_pdc_in_map(
            &map,
            &pos,
            &PersistentDataContainer::new(),
        ));
        assert!(map.contains_key(&pos));
        assert_eq!(
            map.get(&pos).and_then(|e| e.value().get_int("unrelated")),
            Some(7)
        );

        // Once the compound has no remaining keys, clearing PDC prunes the DashMap entry.
        if let Some(mut entry) = map.get_mut(&pos) {
            entry.value_mut().child_tags.remove("unrelated");
        }
        let ((), modified) = update_block_entity_pdc_in_map(&map, &pos, PersistentDataContainer::clear);
        assert!(modified);
        assert!(!map.contains_key(&pos));
    }

    #[test]
    fn item_stack_pdc_survives_full_item_nbt_restart_round_trip() {
        let k_owner = NamespacedKey::new("shop", "owner").expect("valid key");
        let k_uses = NamespacedKey::new("shop", "uses").expect("valid key");
        let k_bound = NamespacedKey::new("shop", "soulbound").expect("valid key");
        let k_meta = NamespacedKey::new("shop", "meta").expect("valid key");

        let mut stack = ItemStack::new(3, &Item::NETHERITE_PICKAXE);
        let mut custom = NbtCompound::new();
        custom.put_string("vanilla_tag", "keep".to_owned());
        stack.set_data_component(CustomDataImpl::new(custom));

        update_item_pdc(&mut stack, |pdc| {
            pdc.set(&k_owner, PdcValue::String("steve".to_owned()));
            pdc.set(&k_uses, PdcValue::Long(987_654_321));
            pdc.set(&k_bound, PdcValue::Bool(true));
            pdc.set(
                &k_meta,
                PdcValue::Compound(BTreeMap::from([
                    ("tier".to_owned(), PdcValue::Int(4)),
                    ("bytes".to_owned(), PdcValue::ByteArray(vec![1, 2, 254])),
                ])),
            );
        });

        let item_nbt = stack
            .to_nbt()
            .expect("non-empty item stack should encode via ItemStack::to_nbt");
        let wire = nbt_binary_round_trip(item_nbt);
        let reloaded = ItemStack::read_item_stack(&wire)
            .expect("reloaded ItemStack should decode via ItemStack::read_item_stack");

        assert_eq!(reloaded.item.id, Item::NETHERITE_PICKAXE.id);
        assert_eq!(reloaded.item_count, 3);
        assert_eq!(
            reloaded
                .get_data_component::<CustomDataImpl>()
                .and_then(|c| c.data.get_string("vanilla_tag")),
            Some("keep")
        );

        let restored_pdc = read_item_pdc(&reloaded);
        assert_eq!(restored_pdc.get_string(&k_owner), Some("steve"));
        assert_eq!(restored_pdc.get_long(&k_uses), Some(987_654_321));
        assert_eq!(restored_pdc.get_bool(&k_bound), Some(true));
        assert_eq!(
            restored_pdc.get(&k_meta),
            Some(&PdcValue::Compound(BTreeMap::from([
                ("tier".to_owned(), PdcValue::Int(4)),
                ("bytes".to_owned(), PdcValue::ByteArray(vec![1, 2, 254])),
            ])))
        );
    }

    #[test]
    fn entity_pdc_survives_real_entity_nbt_restart_round_trip() {
        use crate::test_support::TestWorld;
        use pumpkin_data::entity::EntityType;
        use pumpkin_util::math::vector3::Vector3;

        let world = TestWorld::new();
        let k_boss = NamespacedKey::new("arena", "boss_tier").expect("valid key");
        let k_tag = NamespacedKey::new("arena", "spawn_tag").expect("valid key");
        let k_enraged = NamespacedKey::new("arena", "enraged").expect("valid key");

        let entity = Entity::new(
            (*world).clone(),
            Vector3::new(10.5, 64.0, -4.5),
            &EntityType::ZOMBIE,
        );
        entity
            .custom_data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .put_string("other_plugin", "preserved".to_owned());

        write_entity_pdc(&entity, &{
            let mut pdc = PersistentDataContainer::new();
            pdc.set(&k_boss, PdcValue::Int(7));
            pdc.set(&k_enraged, PdcValue::Bool(true));
            pdc
        });
        update_entity_pdc(&entity, |pdc| {
            pdc.set(&k_tag, PdcValue::String("wave_3".to_owned()));
        });

        let mut saved_nbt = NbtCompound::new();
        entity.write_nbt(&mut saved_nbt);
        let wire_nbt = nbt_binary_round_trip(saved_nbt);

        let reloaded = Entity::new(
            (*world).clone(),
            Vector3::new(0.0, 0.0, 0.0),
            &EntityType::ZOMBIE,
        );
        reloaded.read_nbt_non_mut(&wire_nbt);

        assert_eq!(
            reloaded
                .custom_data
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get_string("other_plugin"),
            Some("preserved")
        );
        let reloaded_pdc = read_entity_pdc(&reloaded);
        assert_eq!(reloaded_pdc.get_int(&k_boss), Some(7));
        assert_eq!(reloaded_pdc.get_bool(&k_enraged), Some(true));
        assert_eq!(reloaded_pdc.get_string(&k_tag), Some("wave_3"));

        // Clearing PDC removes `pumpkin_pdc` while preserving unrelated entity custom data.
        write_entity_pdc(&reloaded, &PersistentDataContainer::new());
        let mut cleared_nbt = NbtCompound::new();
        reloaded.write_nbt(&mut cleared_nbt);
        let cleared_wire = nbt_binary_round_trip(cleared_nbt);

        let reloaded_cleared = Entity::new(
            (*world).clone(),
            Vector3::new(0.0, 0.0, 0.0),
            &EntityType::ZOMBIE,
        );
        reloaded_cleared.read_nbt_non_mut(&cleared_wire);
        assert!(read_entity_pdc(&reloaded_cleared).is_empty());
        assert_eq!(
            reloaded_cleared
                .custom_data
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get_string("other_plugin"),
            Some("preserved")
        );
    }

    #[tokio::test]
    async fn block_entity_and_chunk_pdc_survive_real_server_restart_without_pre_promotion()
    -> Result<(), Box<dyn std::error::Error>> {
        use crate::block::entities::chest::ChestBlockEntity;
        use std::sync::Arc;

        let folder = tempfile::tempdir()?;
        let chunk_pos = Vector2::new(0, 0);
        let chest_a_pos = BlockPos::new(2, 64, 3);
        let chest_b_pos = BlockPos::new(4, 64, 3);

        let k_owner = NamespacedKey::new("claims", "owner").expect("valid key");
        let k_level = NamespacedKey::new("claims", "level").expect("valid key");
        let k_extra = NamespacedKey::new("claims", "extra").expect("valid key");
        let k_chunk_region = NamespacedKey::new("claims", "region").expect("valid key");

        // Boot #1: create two chests, attach block-entity PDC and chunk PDC, save, and shut down.
        let server1 = crate::entity::ai::test_support::server(&folder).await?;
        let world1 = server1
            .worlds
            .load()
            .first()
            .cloned()
            .ok_or("missing overworld on boot #1")?;
        world1.level.get_or_fetch_chunk(chunk_pos, |_| ()).await;

        world1.add_block_entity(Arc::new(ChestBlockEntity::new(chest_a_pos)));
        world1.add_block_entity(Arc::new(ChestBlockEntity::new(chest_b_pos)));

        write_block_entity_pdc(&world1, &chest_a_pos, &{
            let mut pdc = PersistentDataContainer::new();
            pdc.set(&k_owner, PdcValue::String("alice".to_owned()));
            pdc.set(&k_level, PdcValue::Int(3));
            pdc
        });
        write_block_entity_pdc(&world1, &chest_b_pos, &{
            let mut pdc = PersistentDataContainer::new();
            pdc.set(&k_owner, PdcValue::String("bob".to_owned()));
            pdc
        });
        world1.level.read_chunk_sync(&chunk_pos, |chunk| {
            write_chunk_pdc(chunk, &{
                let mut pdc = PersistentDataContainer::new();
                pdc.set(&k_chunk_region, PdcValue::String("spawn_east".to_owned()));
                pdc
            });
        });

        world1.save().await?;
        server1.shutdown().await;

        // Boot #2: reload chunk from Anvil disk without pre-promoting block entities.
        let server2 = crate::entity::ai::test_support::server(&folder).await?;
        let world2 = server2
            .worlds
            .load()
            .first()
            .cloned()
            .ok_or("missing overworld on boot #2")?;
        world2.level.get_or_fetch_chunk(chunk_pos, |_| ()).await;

        // Reading block entity A BEFORE calling `get_block_entity` must still find persisted PDC.
        let reloaded_a = read_block_entity_pdc(&world2, &chest_a_pos);
        assert_eq!(reloaded_a.get_string(&k_owner), Some("alice"));
        assert_eq!(reloaded_a.get_int(&k_level), Some(3));

        // Updating unpromoted block entity B BEFORE calling `get_block_entity` must preserve
        // existing persisted keys AND persist the update across another restart.
        update_block_entity_pdc(&world2, &chest_b_pos, |pdc| {
            assert_eq!(pdc.get_string(&k_owner), Some("bob"));
            pdc.set(&k_extra, PdcValue::Long(42));
        });

        let reloaded_chunk_pdc = world2
            .level
            .read_chunk_sync(&chunk_pos, |chunk| read_chunk_pdc(chunk))
            .ok_or("chunk should be loaded on boot #2")?;
        assert_eq!(
            reloaded_chunk_pdc.get_string(&k_chunk_region),
            Some("spawn_east")
        );

        world2.save().await?;
        server2.shutdown().await;

        // Boot #3: verify chest B's read-modify-write update survived a second full restart.
        let server3 = crate::entity::ai::test_support::server(&folder).await?;
        let world3 = server3
            .worlds
            .load()
            .first()
            .cloned()
            .ok_or("missing overworld on boot #3")?;
        world3.level.get_or_fetch_chunk(chunk_pos, |_| ()).await;

        let reloaded_b = read_block_entity_pdc(&world3, &chest_b_pos);
        assert_eq!(reloaded_b.get_string(&k_owner), Some("bob"));
        assert_eq!(reloaded_b.get_long(&k_extra), Some(42));

        server3.shutdown().await;
        Ok(())
    }
}
