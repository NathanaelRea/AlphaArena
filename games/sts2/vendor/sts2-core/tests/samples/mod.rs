//! Reproducible samples for the imported properties. Run entirely in Rust
//! without launching an external test server or installing tools at runtime.
use rand::{rngs::StdRng, SeedableRng};

pub fn check(count: u64, property: impl Fn(&mut StdRng)) {
    for seed in 0..count {
        property(&mut StdRng::seed_from_u64(seed));
    }
}
