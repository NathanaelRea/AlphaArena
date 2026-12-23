use std::fs;
use std::path::PathBuf;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates parent")
        .parent()
        .expect("repo root")
        .to_path_buf()
}

#[test]
fn hook_dispatch_callsites_match_golden() {
    let combat_loop = repo_root()
        .join("crates")
        .join("sts2-core")
        .join("src")
        .join("combat_loop.rs");
    let src =
        fs::read_to_string(&combat_loop).unwrap_or_else(|e| panic!("read combat_loop.rs: {e}"));

    // Collect every `hooks::dispatch_<name>` reference. The static-text scan
    // is intentionally syntactic — sub-100 LOC and zero-cost — so it stays
    // green even when the dispatcher signatures evolve in P6-3..P6-10.
    // Bead `sts2-rs-6ynt.11`: tighten the matcher to exclude
    // `enchantment_hooks::dispatch_*` (and any future `*_hooks::`
    // sibling-bus call). The census tracks the canonical
    // `hooks::dispatch_*` surface; sibling buses (relic_effects,
    // enchantment_hooks, run_effects) have their own discipline.
    let mut hooks: Vec<String> = src
        .lines()
        .filter_map(|line| {
            let i = line.find("hooks::dispatch_")?;
            if i > 0 && line.as_bytes()[i - 1] == b'_' {
                return None;
            }
            let tail = &line[i + "hooks::".len()..];
            let end = tail
                .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                .unwrap_or(tail.len());
            Some(tail[..end].to_string())
        })
        .collect();
    hooks.sort();
    hooks.dedup();

    let mut actual = String::new();
    for h in &hooks {
        actual.push_str(h);
        actual.push('\n');
    }

    let golden_path = repo_root()
        .join("tests")
        .join("parity")
        .join("hook_call_census.txt");
    let golden = fs::read_to_string(&golden_path)
        .unwrap_or_else(|e| panic!("missing golden {}: {e}", golden_path.display()));

    assert_eq!(
        actual,
        golden,
        "hooks::dispatch_* callsites in combat_loop.rs changed. \
         Re-run, eyeball, then bump {}.",
        golden_path.display()
    );
}
