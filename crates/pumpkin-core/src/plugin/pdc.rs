//! Lightweight, typed key-value metadata container (`PersistentDataContainer` equivalent).
//!
//! Provides a Paper/Bukkit-like typed storage contract keyed by validated [`NamespacedKey`]s
//! with optional [`NbtCompound`] round-tripping so plugins can attach structured custom data
//! without mutating existing vanilla NBT schemas until container storage hooks are wired on
//! items, entities, block entities, and chunks.

use std::collections::{BTreeMap, HashMap};

use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};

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
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn namespaced_key_validation_and_parts() {
        let key = NamespacedKey::new("my_plugin", "stats/wins");
        assert!(key.is_some());
        if let Some(key) = key {
            assert_eq!(key.as_str(), "my_plugin:stats/wins");
            assert_eq!(key.namespace(), "my_plugin");
            assert_eq!(key.key(), "stats/wins");
        }
        assert!(NamespacedKey::new("BadUpper", "k").is_none());
        assert!(NamespacedKey::new("ns", "").is_none());
        assert!(NamespacedKey::new("", "k").is_none());
        assert!(NamespacedKey::parse("no_colon").is_none());
    }

    #[test]
    fn pdc_nbt_round_trip_preserves_typed_values() {
        let mut pdc = PersistentDataContainer::new();
        let Some(k_int) = NamespacedKey::new("demo", "score") else {
            return;
        };
        let Some(k_str) = NamespacedKey::new("demo", "title") else {
            return;
        };
        let Some(k_bytes) = NamespacedKey::new("demo", "blob") else {
            return;
        };
        let Some(k_bool) = NamespacedKey::new("demo", "flagged") else {
            return;
        };
        let Some(k_nested) = NamespacedKey::new("demo", "nested") else {
            return;
        };

        let mut nested = BTreeMap::new();
        nested.insert("x".to_owned(), PdcValue::Double(3.5));

        pdc.set(&k_int, PdcValue::Int(42));
        pdc.set(&k_str, PdcValue::String("champion".to_owned()));
        pdc.set(&k_bytes, PdcValue::ByteArray(vec![1, 2, 3]));
        pdc.set(&k_bool, PdcValue::Bool(true));
        pdc.set(&k_nested, PdcValue::Compound(nested));

        let mut nbt = pdc.to_nbt();
        nbt.put("not_a_valid_key", NbtTag::Int(99));

        let restored = PersistentDataContainer::from_nbt(&nbt);
        assert_eq!(restored.len(), 5);
        assert_eq!(restored.get_int(&k_int), Some(42));
        assert_eq!(restored.get_string(&k_str), Some("champion"));
        assert_eq!(
            restored.get(&k_bytes),
            Some(&PdcValue::ByteArray(vec![1, 2, 3]))
        );
        assert_eq!(restored.get_bool(&k_bool), Some(true));
        assert_eq!(
            restored.get(&k_nested),
            Some(&PdcValue::Compound(BTreeMap::from([(
                "x".to_owned(),
                PdcValue::Double(3.5),
            )])))
        );
    }
}
