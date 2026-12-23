//! Property tests for [`sts2_core::hooks::ValueProps`].
//!
//! Mirrors Python `ValueProp` IntFlag at
//! `sts2-rl-agent@01c094d:sts2_env/core/enums.py:54-62`. Every powered
//! listener arm (Strength / Vulnerable / Weak / Frail / Dexterity)
//! gates on `is_powered()`, so the bitflag laws here are load-bearing.

mod samples;
use rand::{rngs::StdRng, Rng as _};
use sts2_core::hooks::ValueProps;

/// Draw an arbitrary ValueProps value over the documented 5-bit
/// domain (bit 0 is intentionally unused — see Python IntFlag gap
/// preserved at hooks.rs:228-229). We allow `u32` raw values so the
/// laws hold even for hypothetically wider future tags.
fn arb_props(tc: &mut StdRng) -> ValueProps {
    let bits = tc.gen_range::<u32, _>(0..=0xff);
    let mut acc = ValueProps::NONE;
    if bits & 2 != 0 {
        acc = acc.union(ValueProps::UNBLOCKABLE);
    }
    if bits & 4 != 0 {
        acc = acc.union(ValueProps::UNPOWERED);
    }
    if bits & 8 != 0 {
        acc = acc.union(ValueProps::MOVE);
    }
    if bits & 16 != 0 {
        acc = acc.union(ValueProps::SKIP_HURT_ANIM);
    }
    acc
}

#[test]
fn union_is_commutative() {
    samples::check(256, |tc| {
        let a = arb_props(tc);
        let b = arb_props(tc);
        assert_eq!(a.union(b), b.union(a));
    });
}

#[test]
fn union_is_associative() {
    samples::check(256, |tc| {
        let a = arb_props(tc);
        let b = arb_props(tc);
        let c = arb_props(tc);
        assert_eq!(a.union(b).union(c), a.union(b.union(c)));
    });
}

#[test]
fn union_is_idempotent() {
    samples::check(256, |tc| {
        let a = arb_props(tc);
        assert_eq!(a.union(a), a);
    });
}

#[test]
fn none_is_union_identity() {
    samples::check(256, |tc| {
        let a = arb_props(tc);
        assert_eq!(a.union(ValueProps::NONE), a);
        assert_eq!(ValueProps::NONE.union(a), a);
    });
}

#[test]
fn contains_self_always() {
    samples::check(256, |tc| {
        let a = arb_props(tc);
        assert!(a.contains(a));
    });
}

#[test]
fn contains_none_always() {
    samples::check(256, |tc| {
        let a = arb_props(tc);
        assert!(a.contains(ValueProps::NONE));
    });
}

#[test]
fn union_contains_both_operands() {
    samples::check(256, |tc| {
        let a = arb_props(tc);
        let b = arb_props(tc);
        let ab = a.union(b);
        assert!(ab.contains(a), "a ∪ b should contain a");
        assert!(ab.contains(b), "a ∪ b should contain b");
    });
}

#[test]
fn is_powered_matches_python_definition() {
    samples::check(256, |tc| {
        // Python: is_powered = (self & MOVE) and not (self & UNPOWERED)
        let a = arb_props(tc);
        let want = a.contains(ValueProps::MOVE) && !a.contains(ValueProps::UNPOWERED);
        assert_eq!(a.is_powered(), want);
    });
}

#[test]
fn unpowered_dominates_move() {
    samples::check(256, |tc| {
        // Adding UNPOWERED to any set kills is_powered, no matter what else
        // is set. Mirrors how Thorns / FlameBarrier reflections terminate
        // recursion by setting UNPOWERED on the reflective hit
        // (damage.rs:48 + hooks.rs:506 comment chain).
        let a = arb_props(tc);
        let with_unpowered = a.union(ValueProps::UNPOWERED);
        assert!(!with_unpowered.is_powered());
    });
}

#[test]
fn canonical_powered_constants() {
    // Deterministic anchors for the load-bearing constants — the
    // recorder default is MOVE (record_fixture.py:322).
    assert!(ValueProps::MOVE.is_powered());
    assert!(!ValueProps::NONE.is_powered());
    assert!(!ValueProps::UNPOWERED.is_powered());
    assert!(!ValueProps::UNBLOCKABLE.is_powered());
}
