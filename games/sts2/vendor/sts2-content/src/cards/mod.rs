pub mod dispatch;
// What a card face shows for a value the card only knows at play time.
pub mod preview;
pub mod types;

pub use types::{CardEffect, CardKeywords, CardRarity, CardSpec};

// P4-1 (sts2-rs-zcl)
pub mod ironclad_basic;

// P6-3 (sts2-rs-le3)
//   installer: ironclad::install_pool
pub mod ironclad;

// P6-4 (sts2-rs-l2c)
//   installer: silent::install_pool
pub mod silent;

// P6-5 (sts2-rs-l7s)
//   installer: defect::install_pool
pub mod defect;

// P6-7 (sts2-rs-ltq)
//   installer: colorless::install_pool
pub mod colorless;

// P6-7 (sts2-rs-ltq)
//   installer: status::install_pool
pub mod status;

// P6-7 (sts2-rs-ltq)
//   installer: curse::install_pool
pub mod curse;

pub mod necrobinder;

// bay-regent (sts2-rs-bay; plumbing bead sts2-rs-qeo)
//   installer: regent::install_pool
pub mod regent;

// Generated POD spec modules — bead sts2-rs-pmf (P6-1b).
// Compiled to catch CardSpec-shape regressions; not re-exported.
pub(crate) mod card_upgrades_generated;
pub(crate) mod status_specs_generated;

// Aggregate slices over the per-class generated factories above.
// Hand-rolled (357 entries total) so resolve_card_name and the
// `--deck` parser can see every card whose dispatch handler exists.
// Bead `sts2-rs-pjln` (cliext H4).
pub mod spec_index;

// v0.111.0 card values / rarities / keywords / pools overlay (GH #793).
pub mod v0111;
