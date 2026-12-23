//! Which build of the game the engine is simulating.
//!
//! One engine runs every supported game build; the build is a runtime value
//! threaded exactly like ascension: [`crate::run_manager::RunManager::game_version`],
//! [`crate::runstate::RunState::game_version`] and
//! [`crate::CombatState::game_version`]. Behaviour that differs between builds
//! branches on it (design: `docs/plans/2026-10-17-multi-version-v0.111.md`).
//!
//! [`GameVersion::V0_107_1`] is the default and must stay bit-identical to
//! the engine as it was before the multi-version port: every golden, digest
//! and parity fixture predates this enum and is a v0.107.1 artefact.

use std::fmt;
use std::str::FromStr;

/// A supported game build.
///
/// Ordered by release, so `version >= GameVersion::V0_111_0` reads as
/// "from v0.111.0 on".
#[derive(
    Clone,
    Copy,
    Debug,
    Default,
    PartialEq,
    Eq,
    Hash,
    PartialOrd,
    Ord,
    serde::Serialize,
    serde::Deserialize,
)]
pub enum GameVersion {
    /// v0.107.1 — the stable Steam build ("Major Update #2"). Default.
    #[default]
    #[serde(rename = "v0.107.1")]
    V0_107_1,
    /// v0.111.0 — the Steam `public-beta` build (commit `41cef1ea`).
    #[serde(rename = "v0.111.0")]
    V0_111_0,
}

impl GameVersion {
    /// Every supported build, oldest first.
    pub const ALL: [GameVersion; 2] = [GameVersion::V0_107_1, GameVersion::V0_111_0];

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            GameVersion::V0_107_1 => "v0.107.1",
            GameVersion::V0_111_0 => "v0.111.0",
        }
    }

    /// Whether this is the default build ([`GameVersion::V0_107_1`]).
    ///
    /// Digests and wire emitters use it to leave the default build's bytes
    /// untouched: the version is folded in / emitted only when it is not
    /// the default, so every pre-existing v0.107.1 golden stays valid.
    #[must_use]
    pub fn is_default(self) -> bool {
        self == GameVersion::default()
    }


    #[must_use]
    pub fn seed_hash(self, text: &str) -> u64 {
        match self {
            GameVersion::V0_107_1 => {
                u64::from(crate::dotnet_rng::deterministic_hash_code(text) as u32)
            }
            GameVersion::V0_111_0 => xxhash_rust::xxh64::xxh64(text.as_bytes(), 0),
        }
    }

    #[must_use]
    pub fn run_seed_hash(self, seed: &str) -> u64 {
        match self {
            GameVersion::V0_107_1 => self.seed_hash(seed),
            GameVersion::V0_111_0 => match seed.strip_prefix("old") {
                Some(rest) => u64::from(crate::dotnet_rng::deterministic_hash_code(rest) as u32),
                None => self.seed_hash(seed),
            },
        }
    }

    #[must_use]
    pub fn seed_add(self, a: u64, b: u64) -> u64 {
        match self {
            GameVersion::V0_107_1 => u64::from((a as u32).wrapping_add(b as u32)),
            GameVersion::V0_111_0 => a.wrapping_add(b),
        }
    }

    #[must_use]
    pub fn seed_offset(self, seed: u64, offset: i64) -> u64 {
        self.seed_add(seed, offset as u64)
    }

    #[must_use]
    pub fn content_seed(self, seed: u64, offset: i64, name: &str) -> u64 {
        self.seed_add(self.seed_offset(seed, offset), self.seed_hash(name))
    }

    #[must_use]
    pub fn normalize_seed(self, seed: u64) -> u64 {
        match self {
            GameVersion::V0_107_1 => u64::from(seed as u32),
            GameVersion::V0_111_0 => seed,
        }
    }
}

impl fmt::Display for GameVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Error from parsing an unknown game-version string.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("unknown game version {0:?} (expected one of: v0.107.1, v0.111.0)")]
pub struct ParseGameVersionError(pub String);

impl FromStr for GameVersion {
    type Err = ParseGameVersionError;

    /// Accepts `v0.111.0` and `0.111.0` (and the 0.107.1 forms); leading /
    /// trailing whitespace and a capital `V` are tolerated.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let trimmed = s.trim();
        let bare = trimmed
            .strip_prefix('v')
            .or_else(|| trimmed.strip_prefix('V'))
            .unwrap_or(trimmed);
        match bare {
            "0.107.1" => Ok(GameVersion::V0_107_1),
            "0.111.0" => Ok(GameVersion::V0_111_0),
            _ => Err(ParseGameVersionError(s.to_string())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_is_v0107() {
        assert_eq!(GameVersion::default(), GameVersion::V0_107_1);
        assert!(GameVersion::V0_107_1.is_default());
        assert!(!GameVersion::V0_111_0.is_default());
    }

    #[test]
    fn display_parse_round_trip() {
        for v in GameVersion::ALL {
            let s = v.to_string();
            assert!(s.starts_with('v'), "{s}");
            assert_eq!(s.parse::<GameVersion>().unwrap(), v);
            assert_eq!(s[1..].parse::<GameVersion>().unwrap(), v, "bare form");
        }
        assert_eq!(GameVersion::V0_111_0.to_string(), "v0.111.0");
        assert_eq!(GameVersion::V0_107_1.to_string(), "v0.107.1");
    }

    #[test]
    fn parse_accepts_documented_forms() {
        assert_eq!("v0.111.0".parse::<GameVersion>(), Ok(GameVersion::V0_111_0));
        assert_eq!("0.111.0".parse::<GameVersion>(), Ok(GameVersion::V0_111_0));
        assert_eq!(
            " V0.107.1 ".parse::<GameVersion>(),
            Ok(GameVersion::V0_107_1)
        );
        assert_eq!("0.107.1".parse::<GameVersion>(), Ok(GameVersion::V0_107_1));
    }

    #[test]
    fn parse_rejects_unknown() {
        for bad in ["", "v0.103.2", "0.111", "latest", "v0.111.0.1"] {
            assert!(bad.parse::<GameVersion>().is_err(), "{bad:?}");
        }
    }

    #[test]
    fn ordered_by_release() {
        assert!(GameVersion::V0_107_1 < GameVersion::V0_111_0);
        let mut sorted = GameVersion::ALL;
        sorted.sort();
        assert_eq!(sorted, GameVersion::ALL);
    }

    #[test]
    fn serde_uses_canonical_spelling() {
        let json = serde_json::to_string(&GameVersion::V0_111_0).unwrap();
        assert_eq!(json, "\"v0.111.0\"");
        let back: GameVersion = serde_json::from_str("\"v0.107.1\"").unwrap();
        assert_eq!(back, GameVersion::V0_107_1);
    }

    // ── Seed derivation (GH #788) ───────────────────────────────────────

    use crate::dotnet_rng::{deterministic_hash_code, Rng};
    use crate::RunRngSet;

    const V107: GameVersion = GameVersion::V0_107_1;
    const V111: GameVersion = GameVersion::V0_111_0;

    /// XxHash64 reference vectors (seed 0) from the reference `xxhsum -H1`
    /// tool, not from the crate under test.
    #[test]
    fn xxh64_known_vectors() {
        for (text, want) in [
            ("", 0xEF46_DB37_51D8_E999_u64),
            ("up_front", 0x1A8A_7B60_DA24_3E80),
            ("NEOW", 0x1998_9CBA_53B0_5E6D),
            ("act_selection", 0x79A5_D529_9DC6_2D50),
            ("3ACCFREXKR", 0xCCD0_8772_EAB0_03D2),
            ("SLIMES_WEAK", 0xE112_62E7_3FC9_E82E),
            ("rewards", 0x20F3_BF55_0414_6BB3),
        ] {
            assert_eq!(V111.seed_hash(text), want, "xxh64({text:?})");
        }
    }

    #[test]
    fn v0107_seed_hash_is_the_old_hash_as_uint() {
        for text in ["", "up_front", "NEOW", "3ACCFREXKR", "ünïcödé"] {
            assert_eq!(
                V107.seed_hash(text),
                u64::from(deterministic_hash_code(text) as u32),
                "{text:?}"
            );
            assert_eq!(V107.run_seed_hash(text), V107.seed_hash(text));
        }
    }

    #[test]
    fn v0111_old_prefix_keeps_the_old_hash_of_the_remainder() {
        assert_eq!(
            V111.run_seed_hash("old3ACCFREXKR"),
            u64::from(deterministic_hash_code("3ACCFREXKR") as u32)
        );
        assert_eq!(V111.run_seed_hash("3ACCFREXKR"), 0xCCD0_8772_EAB0_03D2);
        // Case-sensitive, prefix-only.
        assert_eq!(V111.run_seed_hash("OLDX"), V111.seed_hash("OLDX"));
        assert_eq!(V111.run_seed_hash("xold"), V111.seed_hash("xold"));
        // The per-name hash never applies the escape hatch.
        assert_eq!(
            V111.seed_hash("old3ACCFREXKR"),
            xxhash_rust::xxh64::xxh64(b"old3ACCFREXKR", 0)
        );
        // v0.107.1 has no escape hatch at all.
        assert_eq!(
            V107.run_seed_hash("old3ACCFREXKR"),
            u64::from(deterministic_hash_code("old3ACCFREXKR") as u32)
        );
    }

    #[test]
    fn seed_add_wraps_in_the_builds_width() {
        assert_eq!(V107.seed_add(0xFFFF_FFFF, 2), 1);
        assert_eq!(V107.seed_add(0x1_0000_0005, 1), 6, "operands truncated");
        assert_eq!(V107.seed_offset(0, -1), 0xFFFF_FFFF);
        assert_eq!(V111.seed_add(u64::MAX, 2), 1);
        assert_eq!(V111.seed_add(0xFFFF_FFFF, 2), 0x1_0000_0001);
        // `(long)` sign extension of a negative int offset.
        assert_eq!(V111.seed_offset(5, -1), 4);
        assert_eq!(V111.seed_offset(0, -1), u64::MAX);
        assert_eq!(V107.normalize_seed(0x1_2345_6789), 0x2345_6789);
        assert_eq!(V111.normalize_seed(0x1_2345_6789), 0x1_2345_6789);
    }

    /// The v0.107.1 primitives reproduce the pre-#788 arithmetic exactly:
    /// `Rng::with_name(i32, name)` and `RunRngSet::new(i32)` are unchanged.
    #[test]
    fn v0107_derivations_are_bit_identical_to_the_legacy_formulas() {
        for seed in [0_i32, 1, -1, 12_345, i32::MIN, i32::MAX, -987_654_321] {
            let legacy = (seed as u32).wrapping_add(deterministic_hash_code("up_front") as u32);
            let set = RunRngSet::new(seed);
            assert_eq!(set.seed, u64::from(seed as u32));
            assert_eq!(set.up_front.seed(), u64::from(legacy));
            assert_eq!(
                set,
                RunRngSet::new_for(V107, u64::from(seed as u32)),
                "{seed}"
            );
            assert_eq!(
                Rng::with_name(seed, "NEOW"),
                set.named("NEOW"),
                "EventModel rng, seed {seed}"
            );
            let floor_legacy = Rng::with_name(seed.wrapping_add(3), "SLIMES_WEAK");
            assert_eq!(floor_legacy, set.named_at(3, "SLIMES_WEAK"), "{seed}");
            assert_eq!(
                set.run_manager,
                Rng::new(seed.wrapping_add(9999)),
                "run_manager stream, seed {seed}"
            );
        }
    }

    const M: u64 = 0xCCD0_8772_EAB0_03D2;

    #[test]
    fn v0111_run_stream_seed_by_hand() {
        let set = RunRngSet::new_for(V111, M);
        assert_eq!(set.seed, M);
        assert_eq!(set.up_front.seed(), 0xE75B_02D3_C4D4_4252);
        assert_eq!(set.map_rngs.len(), 0);
        let mut set = set;
        assert_eq!(set.map_rng(0).seed(), M.wrapping_add(0x0FFB_9C39_6E72_BE02));
        // Python-pin `run_manager` stream: M + 9999 in u64.
        assert_eq!(set.run_manager.seed(), 0xCCD0_8772_EAB0_2AE1);
    }

    #[test]
    fn v0111_per_event_seed_by_hand() {
        let set = RunRngSet::new_for(V111, M);
        assert_eq!(set.named("NEOW").seed(), 0xE669_242D_3E60_623F);
    }

    #[test]
    fn v0111_per_encounter_seed_by_hand() {
        let set = RunRngSet::new_for(V111, M);
        assert_eq!(set.named_at(3, "SLIMES_WEAK").seed(), 0xADE2_EA5A_2A79_EC03);
    }

    #[test]
    fn v0111_player_seed_by_hand() {
        let set = RunRngSet::new_for(V111, M);
        assert_eq!(set.rewards.seed(), 0xEDC4_46C7_EEC4_6F85);
    }

    #[test]
    fn v0111_act_selection_seed_by_hand() {
        let rng = Rng::with_name_for(V111, M, "act_selection");
        assert_eq!(rng.seed(), 0x4676_5C9C_8876_3122);
    }

    /// A v0.111.0 stream is NOT a v0.107.1 stream: the widened seed reaches
    /// `MegaRandom` unchanged, so the draws differ.
    #[test]
    fn v0111_streams_differ_from_v0107() {
        let mut a = RunRngSet::new_for(V107, M);
        let mut b = RunRngSet::new_for(V111, M);
        assert_ne!(a.up_front.seed(), b.up_front.seed());
        let da: Vec<i32> = (0..8).map(|_| a.up_front.next_int(0, 1_000_000)).collect();
        let db: Vec<i32> = (0..8).map(|_| b.up_front.next_int(0, 1_000_000)).collect();
        assert_ne!(da, db);
        // ...and the v0.111.0 one is MegaRandom seeded with the full u64.
        let mut direct = Rng::from_seed(0xE75B_02D3_C4D4_4252);
        let mut fresh = RunRngSet::new_for(V111, M);
        for _ in 0..8 {
            assert_eq!(direct.next_int(0, 99), fresh.up_front.next_int(0, 99));
        }
    }
}
