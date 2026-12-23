use serde_json::Value;
use sts2_core::{
    deterministic_hash_code, generate_act_map, generate_golden_path_map, DotNetRng as Rng,
    MapPointType,
};

fn load_fixture() -> Value {
    // Crate cwd is `crates/sts2-core/`; fixture lives at repo
    // `tests/parity/map_generator_snapshot.json`.
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/parity/map_generator_snapshot.json");
    let bytes = std::fs::read(&path).unwrap_or_else(|e| {
        panic!(
            "fixture {} missing — regenerate via `python3 tests/parity/map_generator_snapshot.py > {}`: {}",
            path.display(),
            path.display(),
            e
        )
    });
    serde_json::from_slice(&bytes).expect("fixture JSON malformed")
}

fn point_type_from_python_name(name: &str) -> MapPointType {
    match name {
        "UNASSIGNED" => MapPointType::Unassigned,
        "UNKNOWN" => MapPointType::Unknown,
        "MONSTER" => MapPointType::Monster,
        "ELITE" => MapPointType::Elite,
        "BOSS" => MapPointType::Boss,
        "SHOP" => MapPointType::Shop,
        "REST_SITE" => MapPointType::RestSite,
        "TREASURE" => MapPointType::Treasure,
        "ANCIENT" => MapPointType::Ancient,
        other => panic!("unknown Python point-type name: {other}"),
    }
}

#[ignore = "v0.103.2 System.Random fixture; superseded by oracle-anchored dotnet_rng tests under v0.107.1 MegaRandom"]
#[test]
fn dotnet_rng_sequences_match_python() {
    let fixture = load_fixture();
    let sequences = fixture
        .get("rng_sequences")
        .expect("missing rng_sequences")
        .as_object()
        .expect("rng_sequences not object");
    for (seed_str, expected_val) in sequences {
        let seed: i64 = seed_str.parse().expect("seed key not int-parsable");
        let mut rng = Rng::new(seed as i32);
        let expected: Vec<i64> = expected_val
            .as_array()
            .expect("sequence not array")
            .iter()
            .map(|v| v.as_i64().expect("sequence elem not int"))
            .collect();
        let got: Vec<i64> = (0..expected.len())
            .map(|_| i64::from(rng.next_int(0, 1_000_000_000)))
            .collect();
        assert_eq!(
            got, expected,
            "DotNetRng sequence diverged from Python for seed={seed}"
        );
    }
}

#[test]
fn deterministic_hash_code_matches_python() {
    let fixture = load_fixture();
    let hash_codes = fixture
        .get("hash_codes")
        .expect("missing hash_codes")
        .as_object()
        .expect("hash_codes not object");
    for (name, expected_val) in hash_codes {
        let expected = expected_val.as_i64().expect("hash not int") as i32;
        let got = deterministic_hash_code(name);
        assert_eq!(got, expected, "hash diverged for {name:?}");
    }
}

#[test]
fn standard_act_map_matches_csharp_snapshot() {
    let fixture = load_fixture();
    let maps = fixture
        .get("maps")
        .expect("missing maps")
        .as_array()
        .expect("maps not array");
    for map_snapshot in maps {
        let seed = map_snapshot
            .get("seed")
            .and_then(Value::as_i64)
            .expect("seed missing") as i32;
        let expected_len = map_snapshot
            .get("map_length")
            .and_then(Value::as_i64)
            .expect("map_length missing");
        let mut rng = Rng::new(seed);
        let act = generate_act_map(15, &mut rng, 0, false, 0, None);
        assert_eq!(
            i64::from(act.map_length),
            expected_len,
            "map_length mismatch for seed {seed}"
        );

        let expected_points = map_snapshot
            .get("points")
            .and_then(Value::as_array)
            .expect("points missing");

        // Build (col, row) → type maps on both sides for comparison.
        let mut got_by_coord: std::collections::BTreeMap<(i32, i32), MapPointType> =
            std::collections::BTreeMap::new();
        for &idx in act.grid.values() {
            let p = act.point(idx);
            got_by_coord.insert((p.col(), p.row()), p.point_type);
        }
        let mut want_by_coord: std::collections::BTreeMap<(i32, i32), MapPointType> =
            std::collections::BTreeMap::new();
        for p in expected_points {
            let col = p.get("col").and_then(Value::as_i64).expect("col") as i32;
            let row = p.get("row").and_then(Value::as_i64).expect("row") as i32;
            let name = p.get("type").and_then(Value::as_str).expect("type");
            want_by_coord.insert((col, row), point_type_from_python_name(name));
        }

        assert_eq!(
            got_by_coord.keys().collect::<Vec<_>>(),
            want_by_coord.keys().collect::<Vec<_>>(),
            "coord set mismatch for seed {seed}"
        );
        for (coord, want_type) in &want_by_coord {
            let got_type = got_by_coord
                .get(coord)
                .copied()
                .unwrap_or(MapPointType::Unassigned);
            assert_eq!(
                got_type, *want_type,
                "point type mismatch at ({}, {}) for seed {seed}",
                coord.0, coord.1
            );
        }

        // Edges set should match too.
        let expected_edges = map_snapshot
            .get("edges")
            .and_then(Value::as_array)
            .expect("edges missing");
        let want_edges: std::collections::BTreeSet<(i32, i32, i32, i32)> = expected_edges
            .iter()
            .map(|e| {
                let arr = e.as_array().expect("edge not array");
                (
                    arr[0].as_i64().expect("e0") as i32,
                    arr[1].as_i64().expect("e1") as i32,
                    arr[2].as_i64().expect("e2") as i32,
                    arr[3].as_i64().expect("e3") as i32,
                )
            })
            .collect();
        let mut got_edges: std::collections::BTreeSet<(i32, i32, i32, i32)> =
            std::collections::BTreeSet::new();
        for &parent_idx in act.grid.values() {
            let parent = act.point(parent_idx);
            for &child_idx in &parent.children {
                let child = act.point(child_idx);
                got_edges.insert((parent.col(), parent.row(), child.col(), child.row()));
            }
        }
        assert_eq!(got_edges, want_edges, "edge set mismatch for seed {seed}");
    }
}

#[test]
fn golden_path_matches_python_snapshot() {
    let fixture = load_fixture();
    let gp = fixture.get("golden_path").expect("missing golden_path");
    let want_len = gp
        .get("map_length")
        .and_then(Value::as_i64)
        .expect("map_length") as i32;
    let want_points = gp.get("points").and_then(Value::as_array).expect("points");
    let m = generate_golden_path_map(1);
    assert_eq!(m.map_length, want_len);
    let mut got_seq: Vec<(i32, i32, MapPointType)> = m
        .points
        .iter()
        .map(|p| (p.col(), p.row(), p.point_type))
        .collect();
    got_seq.sort_by_key(|(c, r, _)| (*r, *c));
    let mut want_seq: Vec<(i32, i32, MapPointType)> = want_points
        .iter()
        .map(|p| {
            (
                p.get("col").and_then(Value::as_i64).expect("col") as i32,
                p.get("row").and_then(Value::as_i64).expect("row") as i32,
                point_type_from_python_name(p.get("type").and_then(Value::as_str).expect("type")),
            )
        })
        .collect();
    want_seq.sort_by_key(|(c, r, _)| (*r, *c));
    assert_eq!(got_seq, want_seq);
}
