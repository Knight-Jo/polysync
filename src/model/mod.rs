use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::str::FromStr;

/// Short device identifier — first 8 bytes of DeviceID (SHA-256 of DER certificate).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ShortID(u64);

impl ShortID {
    pub fn new(id: u64) -> Self {
        Self(id)
    }

    pub fn as_u64(&self) -> u64 {
        self.0
    }
}

impl fmt::Display for ShortID {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:016x}", self.0)
    }
}

impl FromStr for ShortID {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let s = s.trim();
        if s.len() != 16 {
            return Err(format!("ShortID must be 16 hex chars, got {}", s.len()));
        }
        u64::from_str_radix(s, 16)
            .map(ShortID)
            .map_err(|e| format!("invalid hex ShortID: {e}"))
    }
}

impl Serialize for ShortID {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for ShortID {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        ShortID::from_str(&s).map_err(serde::de::Error::custom)
    }
}

/// Version vector tracking per-device modification counters.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VersionVector {
    counters: HashMap<ShortID, u64>,
}

impl VersionVector {
    pub fn new() -> Self {
        Self {
            counters: HashMap::new(),
        }
    }

    pub fn increment(&mut self, device: ShortID) {
        let count = self.counters.entry(device).or_insert(0);
        *count += 1;
    }

    pub fn get(&self, device: &ShortID) -> u64 {
        self.counters.get(device).copied().unwrap_or(0)
    }

    pub fn counters(&self) -> &HashMap<ShortID, u64> {
        &self.counters
    }

    /// Compare two version vectors for 4-tier conflict arbitration.
    pub fn relation(&self, other: &VersionVector) -> VersionRelation {
        let mut keys: HashSet<&ShortID> = self.counters.keys().collect();
        keys.extend(other.counters.keys());

        let mut self_behind = false;
        let mut other_behind = false;

        for key in keys {
            let s = self.get(key);
            let o = other.get(key);
            if s < o {
                self_behind = true;
            } else if s > o {
                other_behind = true;
            }
        }

        match (self_behind, other_behind) {
            (false, false) => VersionRelation::Equal,
            (true, false) => VersionRelation::Dominated,
            (false, true) => VersionRelation::Dominates,
            (true, true) => VersionRelation::Concurrent,
        }
    }
}

impl Default for VersionVector {
    fn default() -> Self {
        Self::new()
    }
}

/// Result of comparing two version vectors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VersionRelation {
    /// Self dominates other (self is strictly newer).
    Dominates,
    /// Self is dominated by other (self is strictly older).
    Dominated,
    /// Both vectors are identical.
    Equal,
    /// Vectors have diverged (conflict).
    Concurrent,
}

/// File metadata tracked by the sync system.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileInfo {
    pub name: String,
    pub size: u64,
    pub hash: Vec<u8>,
    pub mtime: i64,
    pub version: VersionVector,
    pub modified_by: ShortID,
    pub deleted: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    // ── ShortID ──

    #[test]
    fn creates_shortid() {
        let id = ShortID::new(42);
        assert_eq!(id.as_u64(), 42);
    }

    #[test]
    fn display_formats_as_16_char_hex() {
        let id = ShortID::new(0xABCD);
        assert_eq!(id.to_string(), "000000000000abcd");
    }

    #[test]
    fn from_str_parses_hex() {
        let id: ShortID = "000000000000abcd".parse().unwrap();
        assert_eq!(id.as_u64(), 0xABCD);
    }

    #[test]
    fn from_str_rejects_wrong_length() {
        let result: Result<ShortID, _> = "abcd".parse();
        assert!(result.is_err());
        assert!(result.unwrap_err().contains("16 hex chars"));
    }

    #[test]
    fn from_str_rejects_invalid_hex() {
        let result: Result<ShortID, _> = "00000000000000gh".parse();
        assert!(result.is_err());
    }

    #[test]
    fn shortid_serde_roundtrip() {
        let id = ShortID::new(0xDEAD_BEEF);
        let json = serde_json::to_string(&id).unwrap();
        assert!(json.contains("deadbeef"));
        let parsed: ShortID = serde_json::from_str(&json).unwrap();
        assert_eq!(id, parsed);
    }

    #[test]
    fn shortid_equality_and_hash() {
        let a = ShortID::new(1);
        let b = ShortID::new(1);
        let c = ShortID::new(2);
        assert_eq!(a, b);
        assert_ne!(a, c);
    }

    // ── VersionVector ──

    #[test]
    fn new_is_empty() {
        let v = VersionVector::new();
        assert_eq!(v.get(&ShortID::new(1)), 0);
    }

    #[test]
    fn increment_adds_device() {
        let mut v = VersionVector::new();
        v.increment(ShortID::new(1));
        assert_eq!(v.get(&ShortID::new(1)), 1);
    }

    #[test]
    fn increment_increases_counter() {
        let mut v = VersionVector::new();
        let device = ShortID::new(1);
        v.increment(device);
        v.increment(device);
        assert_eq!(v.get(&device), 2);
    }

    #[test]
    fn get_returns_zero_for_unknown() {
        let v = VersionVector::new();
        assert_eq!(v.get(&ShortID::new(99)), 0);
    }

    #[test]
    fn relation_equal_empty() {
        let a = VersionVector::new();
        let b = VersionVector::new();
        assert_eq!(a.relation(&b), VersionRelation::Equal);
    }

    #[test]
    fn relation_equal_same_counters() {
        let mut a = VersionVector::new();
        a.increment(ShortID::new(1));
        let mut b = VersionVector::new();
        b.increment(ShortID::new(1));
        assert_eq!(a.relation(&b), VersionRelation::Equal);
    }

    #[test]
    fn relation_dominates() {
        let mut a = VersionVector::new();
        a.increment(ShortID::new(1));
        a.increment(ShortID::new(1));
        let mut b = VersionVector::new();
        b.increment(ShortID::new(1));
        assert_eq!(a.relation(&b), VersionRelation::Dominates);
        assert_eq!(b.relation(&a), VersionRelation::Dominated);
    }

    #[test]
    fn relation_concurrent() {
        let mut a = VersionVector::new();
        a.increment(ShortID::new(1));
        a.increment(ShortID::new(1));
        let mut b = VersionVector::new();
        b.increment(ShortID::new(1));
        b.increment(ShortID::new(2));
        assert_eq!(a.relation(&b), VersionRelation::Concurrent);
        assert_eq!(b.relation(&a), VersionRelation::Concurrent);
    }

    #[test]
    fn version_vector_serde_roundtrip() {
        let mut v = VersionVector::new();
        v.increment(ShortID::new(0xABCD));
        let json = serde_json::to_string(&v).unwrap();
        let parsed: VersionVector = serde_json::from_str(&json).unwrap();
        assert_eq!(v, parsed);
    }

    // ── FileInfo ──

    #[test]
    fn fileinfo_serde_roundtrip() {
        let mut version = VersionVector::new();
        version.increment(ShortID::new(1));
        let info = FileInfo {
            name: "test.txt".into(),
            size: 1024,
            hash: vec![0u8; 32],
            mtime: 1700000000,
            version,
            modified_by: ShortID::new(1),
            deleted: false,
        };
        let json = serde_json::to_string(&info).unwrap();
        let parsed: FileInfo = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.name, "test.txt");
        assert_eq!(parsed.size, 1024);
        assert!(!parsed.deleted);
    }

    #[test]
    fn fileinfo_not_deleted_by_default() {
        let info = FileInfo {
            name: "file".into(),
            size: 0,
            hash: vec![],
            mtime: 0,
            version: VersionVector::new(),
            modified_by: ShortID::new(1),
            deleted: false,
        };
        assert!(!info.deleted);
    }

    #[test]
    fn fileinfo_version_tracks_modifications() {
        let mut version = VersionVector::new();
        version.increment(ShortID::new(42));
        let info = FileInfo {
            name: "data.bin".into(),
            size: 4096,
            hash: vec![0xAA; 32],
            mtime: 1700000000,
            version: version.clone(),
            modified_by: ShortID::new(42),
            deleted: false,
        };
        assert_eq!(info.version.get(&ShortID::new(42)), 1);
        assert_eq!(info.modified_by.as_u64(), 42);
    }
}
