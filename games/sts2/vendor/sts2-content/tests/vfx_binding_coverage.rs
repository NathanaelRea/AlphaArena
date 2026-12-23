use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use sts2_content::monster_dispatch::{build_ai, MonsterSpawnArgs, SpawnPosition};
use sts2_core::monster_ai::MonsterState;
use sts2_core::MonsterKind;

struct Aliases {
    monsters: HashMap<String, String>,
    states: HashMap<String, String>,
}

impl Aliases {
    fn monster_key(&self, kind: MonsterKind) -> &str {
        let name = kind.python_name();
        self.monsters.get(name).map_or(name, String::as_str)
    }

    fn state_id<'a>(&'a self, monster: &str, state_id: &'a str) -> &'a str {
        self.states
            .get(&format!("{monster}:{state_id}"))
            .map_or(state_id, String::as_str)
    }
}

fn candidate_keys(monster: &str, state_id: &str) -> [String; 2] {
    [
        format!("{monster}:{state_id}_MOVE"),
        format!("{monster}:{state_id}"),
    ]
}

const EXEMPT: &[(&str, &str)] = &[
    ("FrogKnight:FOR_THE_QUEEN_MOVE", "pure self-buff, no hit-vfx call in C#"),
    ("Nibbit:HISS_MOVE", "pure self-buff (Strength), no hit-vfx call in C#"),
    (
        "FuzzyWurmCrawler:INHALE_MOVE",
        "pure self-buff (Strength), no hit-vfx call in C#",
    ),
    ("CubexConstruct:CHARGE_UP_MOVE", "pure self-buff, no hit-vfx call in C#"),
    (
        "Flyconid:VULNERABLE_SPORES_MOVE",
        "pure debuff (Vulnerable), no hit-vfx call in C#",
    ),
    ("Mawler:ROAR_MOVE", "pure debuff (Vulnerable), no hit-vfx call in C#"),
    (
        "SlitheringStrangler:CONSTRICT_MOVE",
        "pure debuff (Constrict), no hit-vfx call in C#",
    ),
    ("BruteRubyRaider:ROAR_MOVE", "pure self-buff, no hit-vfx call in C#"),
    ("CrossbowRubyRaider:RELOAD_MOVE", "pure Defend, no hit-vfx call in C#"),
    ("Vantom:PREPARE_MOVE", "pure self-buff, no hit-vfx call in C#"),
    ("CeremonialBeast:STAMP_MOVE", "pure self-buff (Plow), no hit-vfx call in C#"),
    ("Fogmog:ILLUSION_MOVE", "Summon, no hit-vfx call in C#"),
    ("Noisebot:NOISE_MOVE", "StatusCard, no hit-vfx call in C#"),
    ("Rocket:RECHARGE_MOVE_MOVE", "pure Sleep, no hit-vfx call in C#"),
    (
        "SlimedBerserker:VOMIT_ICHOR_MOVE_MOVE",
        "StatusCard, no hit-vfx call in C#",
    ),
    (
        "WaterfallGiant:SIPHON_MOVE",
        "pure Heal+self-buff, no hit-vfx call in C#",
    ),
    ("KinPriest:RITUAL_MOVE_MOVE", "pure self-buff, no hit-vfx call in C#"),
    ("KinFollower:POWER_DANCE_MOVE", "pure self-buff, no hit-vfx call in C#"),
    ("BowlbugNectar:BUFF_MOVE", "pure self-buff, no hit-vfx call in C#"),
    (
        "BowlbugSilk:TOXIC_SPIT_MOVE",
        "pure debuff (Weak), no hit-vfx call in C#",
    ),
    ("Exoskeleton:ENRAGE_MOVE", "pure self-buff, no hit-vfx call in C#"),
    (
        "HunterKiller:TENDERIZING_GOOP_MOVE_MOVE",
        "pure debuff (Tender), no hit-vfx call in C#",
    ),
    (
        "LouseProgenitor:CURL_AND_GROW_MOVE_MOVE",
        "pure Defend+self-buff, no hit-vfx call in C#",
    ),
    (
        "Entomancer:PHEROMONE_SPIT_MOVE",
        "pure self-buff, no hit-vfx call in C#",
    ),
    (
        "TheInsatiable:SALIVATE_MOVE",
        "pure self-buff, no hit-vfx call in C#",
    ),
    (
        "KnowledgeDemon:CURSE_OF_KNOWLEDGE_MOVE",
        "pure debuff (Weak), no hit-vfx call in C#",
    ),
    ("Crusher:ADAPT_MOVE", "pure self-buff, no hit-vfx call in C#"),
    ("Rocket:CHARGE_UP_MOVE_MOVE", "pure self-buff, no hit-vfx call in C#"),
    (
        "ScrollOfBiting:MORE_TEETH_MOVE",
        "pure self-buff, no hit-vfx call in C#",
    ),
    ("TurretOperator:RELOAD_MOVE_MOVE", "pure self-buff, no hit-vfx call in C#"),
    (
        "Axebot:BOOT_UP_MOVE",
        "pure Defend+self-buff, no hit-vfx call in C#",
    ),
    ("Guardbot:GUARD_MOVE", "pure Defend, no hit-vfx call in C#"),
    ("Fabricator:FABRICATE_MOVE", "Summon, no hit-vfx call in C#"),
    (
        "SlimedBerserker:LEECHING_HUG_MOVE_MOVE",
        "pure debuff+self-buff, no hit-vfx call in C#",
    ),
    (
        "TheLost:DEBILITATING_SMOG_MOVE",
        "pure debuff+self-buff, no hit-vfx call in C#",
    ),
    (
        "TheForgotten:MIASMA_MOVE",
        "pure debuff+Defend+self-buff, no hit-vfx call in C#",
    ),
    // Also exempts MysteriousKnight (shares this row via the monster alias).
    ("FlailKnight:WAR_CHANT_MOVE", "pure self-buff, no hit-vfx call in C#"),
    ("MagiKnight:DAMPEN_MOVE", "pure debuff (Dampen), no hit-vfx call in C#"),
    ("MagiKnight:PREP_MOVE", "pure Defend, no hit-vfx call in C#"),
    ("SpectralKnight:HEX_MOVE", "pure debuff (Hex), no hit-vfx call in C#"),
    (
        "MechaKnight:WINDUP_MOVE",
        "pure Defend+self-buff, no hit-vfx call in C#",
    ),
    (
        "Aeonglass:INCREASING_INTENSITY_MOVE_MOVE",
        "StatusCard+self-buff, no hit-vfx call in C#",
    ),
    (
        "Queen:BURN_BRIGHT_FOR_ME_MOVE_MOVE",
        "pure self-buff+Defend, no hit-vfx call in C#",
    ),
    ("Queen:ENRAGE_MOVE_MOVE", "pure self-buff, no hit-vfx call in C#"),
    (
        "Queen:PUPPET_STRINGS_MOVE_MOVE",
        "CardDebuffIntent, no hit-vfx call in C#",
    ),
    (
        "Queen:YOURE_MINE_MOVE_MOVE",
        "pure debuff (Frail/Weak/Vulnerable), no hit-vfx call in C#; real C# id is `YOU_ARE_MINE_MOVE`",
    ),
    (
        "TestSubject:BURNING_GROWL_MOVE",
        "StatusCard+self-buff, no hit-vfx call in C#",
    ),
    ("FakeMerchantMonster:ENRAGE_MOVE", "pure self-buff, no hit-vfx call in C#"),
    (
        "PunchConstruct:READY_MOVE",
        "pure Defend, no hit-vfx call in C#",
    ),
    ("CorpseSlug:GOOP_MOVE", "pure debuff (Frail), no hit-vfx call in C#"),
    (
        "Seapunk:BUBBLE_BURP_MOVE",
        "pure self-buff+Defend, no hit-vfx call in C#",
    ),
    (
        "CalcifiedCultist:INCANTATION_MOVE",
        "pure self-buff (Ritual), no hit-vfx call in C#",
    ),
    (
        "DampCultist:INCANTATION_MOVE",
        "pure self-buff (Ritual), no hit-vfx call in C#",
    ),
    ("SewerClam:PRESSURIZE_MOVE", "pure self-buff, no hit-vfx call in C#"),
    (
        "TwoTailedRat:SCREECH_MOVE",
        "pure debuff (Frail), no hit-vfx call in C#",
    ),
    (
        "PhantasmalGardener:ENLARGE_MOVE",
        "pure self-buff, no hit-vfx call in C#",
    ),
    (
        "WaterfallGiant:PRESSURIZE_MOVE",
        "pure self-buff (SteamEruption), no hit-vfx call in C#",
    ),
    (
        "SoulFysh:FADE_MOVE",
        "pure self-buff (Intangible), no hit-vfx call in C#",
    ),
    (
        "LagavulinMatriarch:SOUL_SIPHON_MOVE",
        "pure debuff+self-buff, no hit-vfx call in C#",
    ),
    (
        "ShrinkerBeetle:SHRINK_MOVE",
        "pure debuff-strong, no hit-vfx call in C#; real C# id is `SHRINKER_MOVE`",
    ),
    (
        "SpinyToad:SPINES_MOVE",
        "pure self-buff (Thorns), no hit-vfx call in C#; real C# id is `PROTRUDING_SPIKES_MOVE`",
    ),
    (
        "SnappingJaxfruit:ENERGY_ORB_MOVE_MOVE",
        "Attack intent, C# chains no WithHitFx/WithHitVfxNode override",
    ),
    (
        "LouseProgenitor:POUNCE_MOVE_MOVE",
        "Attack intent, C# chains no WithHitFx/WithHitVfxNode override",
    ),
    (
        "SlimedBerserker:FURIOUS_PUMMELING_MOVE_MOVE",
        "MultiAttack intent, C# chains no WithHitFx/WithHitVfxNode override",
    ),
    (
        "SlimedBerserker:SMOTHER_MOVE_MOVE",
        "Attack intent, C# chains no WithHitFx/WithHitVfxNode override",
    ),
    (
        "SpectralKnight:SOUL_FLAME_MOVE",
        "MultiAttack intent, C# chains no WithHitFx/WithHitVfxNode override",
    ),
    (
        "SoulNexus:DRAIN_LIFE_MOVE_MOVE",
        "Attack intent, C# chains no WithHitFx/WithHitVfxNode override",
    ),
    (
        "TestSubject:MULTI_CLAW_MOVE",
        "MultiAttack intent, C# chains no WithHitFx/WithHitVfxNode override",
    ),
    (
        "TestSubject:PHASE3_LACERATE_MOVE",
        "MultiAttack intent, C# chains no WithHitFx/WithHitVfxNode override",
    ),
    (
        "WaterfallGiant:EXPLODE_MOVE",
        "DeathBlow (self-destruct), C# chains no WithHitFx/WithHitVfxNode override",
    ),
    // ── Sleep / stun / escape / cycle-reset / silent, no hit-vfx call ──
    (
        "OwlMagistrate:JUDICIAL_FLIGHT_MOVE",
        "escape move, no hit-vfx call in C#",
    ),
    ("Wriggler:SPAWNED_MOVE_MOVE", "pure Stun, no hit-vfx call in C#"),
    ("ThievingHopper:ESCAPE_MOVE_MOVE", "Escape intent, no hit-vfx call in C#"),
    (
        "ThievingHopper:FLUTTER_MOVE_MOVE",
        "pure self-buff (Flutter), no hit-vfx call in C#",
    ),
    (
        "Tunneler:BURROW_MOVE_MOVE",
        "pure self-buff+Defend (burrow), no hit-vfx call in C#",
    ),
    ("Chomper:SCREECH_MOVE", "StatusCard, no hit-vfx call in C#"),
    ("Myte:TOXIC_MOVE_MOVE", "StatusCard, no hit-vfx call in C#"),
    ("ToughEgg:HATCH_MOVE_MOVE", "Summon, no hit-vfx call in C#"),
    ("Ovicopter:LAY_EGGS_MOVE_MOVE", "Summon, no hit-vfx call in C#"),
    (
        "Ovicopter:NUTRITIONAL_PASTE_MOVE_MOVE",
        "pure self-buff, no hit-vfx call in C#",
    ),
    ("SlumberingBeetle:SNORE_MOVE_MOVE", "pure Sleep, no hit-vfx call in C#"),
    ("TheObscura:ILLUSION_MOVE_MOVE", "Summon, no hit-vfx call in C#"),
    (
        "TheObscura:SAIL_MOVE_MOVE",
        "pure self-buff (`WailMove`), no hit-vfx call in C#",
    ),
    // Also exempts DecimillipedeSegmentFront/Middle/Back (share this row
    // via the monster alias).
    ("DecimillipedeSegment:DEAD_MOVE", "no intent, no hit-vfx call in C#"),
    ("DecimillipedeSegment:REATTACH_MOVE", "pure Heal, no hit-vfx call in C#"),
    (
        "MechaKnight:FLAMETHROWER_MOVE",
        "StatusCard, no hit-vfx call in C#",
    ),
    (
        "Osty:HAUNT_MOVE",
        "C#'s ONLY state is a bare `NOTHING_MOVE` self-loop with no intent \
         argument at all — no hit-vfx call possible",
    ),
    (
        "TestSubject:RESPAWN_MOVE",
        "pure Heal+self-buff, no hit-vfx call in C#",
    ),
    ("Architect:NOTHING_MOVE", "silent monster, no hit-vfx call in C#"),
    ("Byrdpip:NOTHING_MOVE_MOVE", "silent monster, no hit-vfx call in C#"),
    ("PaelsLegion:NOTHING_MOVE_MOVE", "silent monster, no hit-vfx call in C#"),
    ("BattleFriendV1:NOTHING_MOVE_MOVE", "silent monster, no hit-vfx call in C#"),
    ("BattleFriendV2:NOTHING_MOVE_MOVE", "silent monster, no hit-vfx call in C#"),
    ("BattleFriendV3:NOTHING_MOVE_MOVE", "silent monster, no hit-vfx call in C#"),
    ("BigDummy:NOTHING_MOVE", "test fixture, no hit-vfx call in C#"),
    ("OneHpMonster:NOTHING_MOVE", "test fixture, no hit-vfx call in C#"),
    ("TenHpMonster:NOTHING_MOVE", "test fixture, no hit-vfx call in C#"),
    (
        "SingleAttackMoveMonster:POKE_MOVE",
        "test fixture, no hit-vfx call in C#",
    ),
    (
        "MultiAttackMoveMonster:POKE_MOVE",
        "test fixture, no hit-vfx call in C#",
    ),
    ("Toadpole:SPIKEN_MOVE_MOVE", "pure self-buff (Thorns), no hit-vfx call in C#"),
    ("SneakyGremlin:SPAWNED_MOVE", "pure Stun, no hit-vfx call in C#"),
    ("FatGremlin:FLEE_MOVE", "Escape intent, no hit-vfx call in C#"),
    ("FatGremlin:SPAWNED_MOVE", "pure Stun, no hit-vfx call in C#"),
    ("TwoTailedRat:CALL_FOR_BACKUP_MOVE", "Summon, no hit-vfx call in C#"),
    ("TerrorEel:STUN_MOVE_MOVE", "pure Stun, no hit-vfx call in C#"),
    ("WaterfallGiant:ABOUT_TO_BLOW_MOVE", "pure Stun, no hit-vfx call in C#"),
    ("LagavulinMatriarch:SLEEP_MOVE", "pure Sleep, no hit-vfx call in C#"),
    (
        "ThievingHopper:STUNNED_MOVE_MOVE",
        "Stun intent; reached via `FlutterPower.AfterDamageReceived` -> \
         `CreatureCmd.Stun(Owner, StunnedMove, nextState)` \
         (FlutterPower.cs:48) — see act2_hive.rs:1038",
    ),
    (
        "CorpseSlug:STUNNED_MOVE",
        "runtime-synthesized, no static MoveState(...) at all — \
         `RavenousPower.AfterDeath` -> `CreatureCmd.Stun(Owner, \
         StunnedMove)` (RavenousPower.cs:32); see act1_underdocks.rs:361",
    ),
    (
        "LagavulinMatriarch:WAKE_UP_MOVE_MOVE",
        "runtime-synthesized, no static MoveState(...) at all — \
         `AsleepPower.AfterDamageReceived` -> `CreatureCmd.Stun(Owner, \
         WakeUpMove, \"SLASH_MOVE\")` (AsleepPower.cs:33); see \
         act1_underdocks.rs:2392",
    ),
    (
        "SlumberingBeetle:WAKE_UP_MOVE_MOVE",
        "runtime-synthesized, no static MoveState(...) at all \
         (`WakeUpMove`, SlumberingBeetle.cs:96, is a plain method) — \
         `SlumberPower.AfterDamageReceived` -> `CreatureCmd.Stun(Owner, \
         WakeUpMove, \"ROLL_OUT_MOVE\")` (SlumberPower.cs:29)",
    ),
    (
        "Tunneler:DIZZY_MOVE_MOVE",
        "Stun intent; reached via `BurrowedPower.AfterBlockBroken` -> \
         `CreatureCmd.Stun(Owner, StillDizzyMove, \"BITE_MOVE\")` \
         (BurrowedPower.cs:32)",
    ),
    (
        "BowlbugRock:DIZZY_MOVE",
        "Stun intent; `ImbalancedPower.AfterDamageGiven`'s `BowlbugRock` \
         branch flags `IsOffBalance`, and the monster's own `DizzyMove` \
         then calls `CreatureCmd.Stun(Creature, DizzyMove)` \
         (BowlbugRock.cs:100)",
    ),
    (
        "CeremonialBeast:STUN_MOVE",
        "Stun intent; reached via `PlowPower.AfterDamageReceived`'s \
         `CeremonialBeast` branch -> `CreatureCmd.Stun(Owner, StunnedMove, \
         BeastCryState.StateId)` (PlowPower.cs:45)",
    ),
    // ── BygoneEffigy: two Sleep states and a Buff wake, all confirmed
    // no-hit-vfx-call; state-id renames noted for anyone chasing them. ──
    (
        "BygoneEffigy:INITIAL_SLEEP_MOVE",
        "pure Sleep, no hit-vfx call in C# (`InitialSleepMove`, real id \
         `SLEEP_MOVE`)",
    ),
    (
        "BygoneEffigy:SLEEP_MOVE",
        "pure Sleep, no hit-vfx call in C# (`SleepMove`, real id \
         `SLEEP_MOVE_2`)",
    ),
    ("BygoneEffigy:WAKE_MOVE", "pure self-buff, no hit-vfx call in C#"),
];

fn table_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../../sts2-wiki/data/v0.107.1/vfx_bindings.json")
}

fn load_json() -> serde_json::Value {
    let path = table_path();
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()));
    serde_json::from_str(&text)
        .unwrap_or_else(|e| panic!("failed to parse {}: {e}", path.display()))
}

fn load_table(json: &serde_json::Value) -> HashSet<String> {
    json["bindings"]
        .as_array()
        .expect("bindings must be an array")
        .iter()
        .filter(|b| b["kind"] == "move")
        .map(|b| {
            b["owner"]
                .as_str()
                .expect("owner must be a string")
                .to_string()
        })
        .collect()
}

/// Reads one `aliases` sub-table: `{ "<key>": { "<field>": "...", "reason":
/// "..." } }`. A missing section is a hard failure, not an empty map — the
/// published table not carrying these means the renderer is not applying
/// them either, which is exactly the silent state this gate exists to catch.
fn load_alias_map(json: &serde_json::Value, section: &str, field: &str) -> HashMap<String, String> {
    json["aliases"][section]
        .as_object()
        .unwrap_or_else(|| {
            panic!(
                "vfx_bindings.json has no `aliases.{section}` object — regenerate it \
                 with `just extract-vfx-bindings` (sts2-wiki)"
            )
        })
        .iter()
        .map(|(key, value)| {
            let target = value[field]
                .as_str()
                .unwrap_or_else(|| panic!("aliases.{section}[{key}] has no `{field}` string"));
            (key.clone(), target.to_string())
        })
        .collect()
}

fn load_aliases(json: &serde_json::Value) -> Aliases {
    Aliases {
        monsters: load_alias_map(json, "monsters", "monster"),
        states: load_alias_map(json, "states", "state"),
    }
}

#[test]
fn every_engine_move_id_resolves_to_a_binding_row() {
    // Extracted from the game (`just extract-vfx-bindings`), not published.
    if !table_path().is_file() {
        eprintln!("skipping: {} not present", table_path().display());
        return;
    }
    let json = load_json();
    let table = load_table(&json);
    let aliases = load_aliases(&json);
    let exempt: HashMap<&str, &str> = EXEMPT.iter().copied().collect();

    let mut unmatched: Vec<String> = Vec::new();
    // Which `EXEMPT` keys actually got consulted (i.e. no candidate/alias
    // resolved first) AND matched — see the dead-entry check below. Records
    // the &'static str straight from `EXEMPT` (via `get_key_value`), not the
    // locally-built `exempt_key`, so the final diff is against `EXEMPT`
    // itself.
    let mut consulted_exempt: HashSet<&str> = HashSet::new();
    let mut checked = 0usize;

    for kind in MonsterKind::ALL_KNOWN {
        let ai = build_ai(*kind, MonsterSpawnArgs::None, SpawnPosition::default());
        let mut moves_for_kind = 0usize;
        for (_, state) in ai.states.iter() {
            let MonsterState::Move(mv) = state else {
                continue;
            };
            checked += 1;
            moves_for_kind += 1;
            let monster = aliases.monster_key(*kind);
            let candidates = candidate_keys(monster, mv.id);
            let exempt_key = candidates[0].clone();

            if candidates.iter().any(|k| table.contains(k)) {
                continue;
            }
            let real_id = aliases.state_id(monster, mv.id);
            if real_id != mv.id {
                let aliased = format!("{monster}:{real_id}");
                if table.contains(&aliased) {
                    continue;
                }
                unmatched.push(format!(
                    "{exempt_key} (aliased to {aliased}, which is ALSO missing)"
                ));
                continue;
            }
            if let Some((&k, _)) = exempt.get_key_value(exempt_key.as_str()) {
                consulted_exempt.insert(k);
                continue;
            }
            unmatched.push(exempt_key);
        }
        assert!(
            moves_for_kind > 0,
            "MonsterKind::{kind:?} built a state table with zero Move \
             states — a `build_ai` match arm may be silently returning an \
             empty/degenerate AI for this kind, which would make this gate \
             pass for it vacuously rather than actually checking it"
        );
    }

    assert!(checked > 0, "no monster-AI move states were walked at all");
    assert!(
        checked >= 300,
        "only {checked} move states were walked across the whole roster — \
         suspiciously low (356 as of this test's introduction, and the \
         committed table alone has 225 move rows) for a gate that claims \
         to check ~120 MonsterKinds; a dispatch or iteration bug would \
         show up here as a pass that checked almost nothing"
    );

    // Every `EXEMPT` entry must be reachable and actually needed — a dead
    // entry (one no engine state ever looks up, or one a real table row
    // resolves before `EXEMPT` is ever consulted) is invisible dead weight
    // at best and a wrong, unverified claim at worst: `OwlMagistrate:VERDICT_MOVE`
    // was exactly this — a real attack move with a real bare-id table row,
    // exempted under a fabricated "no intent" reason that nothing ever
    // caught because the bare candidate always resolved first. This
    // assertion makes that class of bug fail loudly instead of sitting
    // unnoticed.
    let mut dead_exempt: Vec<&str> = EXEMPT
        .iter()
        .map(|(k, _)| *k)
        .filter(|k| !consulted_exempt.contains(k))
        .collect();
    dead_exempt.sort_unstable();
    assert!(
        dead_exempt.is_empty(),
        "{} EXEMPT entries were never consulted by any engine state — \
         delete them (a real table row or alias already resolves the key \
         first, or no MonsterKind ever produces that state at all):\n{}",
        dead_exempt.len(),
        dead_exempt.join("\n")
    );

    unmatched.sort();
    assert!(
        unmatched.is_empty(),
        "{} engine move ids have no binding row under any candidate key. \
         Either the extractor missed the C# call site, the id needs a \
         state-alias entry in `extract_vfx_bindings.py`, or the state \
         genuinely cannot produce a hit \
         effect (add an EXEMPT entry with a one-line reason):\n{}",
        unmatched.len(),
        unmatched.join("\n")
    );
}
