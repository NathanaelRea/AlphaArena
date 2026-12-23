# STS2 simulator source

The [AlphaArena adapter and build guide](../../benchmarks/sts2/README.md) use
this optional Rust workspace. Edit the Rust files here. Setup only handles
external data and never changes the source.

## Origin

The import starts from the [AlphaDefect Rust engine](https://github.com/hmty-CHEN/AlphaDefect-Public/tree/51b6ccba61d181740a040be0d76874a8f72ad544/rust-engine)
at `51b6ccba61d181740a040be0d76874a8f72ad544`, targeting game v0.111.0.

* [sts2-serve](crates/sts2-serve) contains the session, decision and observation
  code. [normalization.py](../../benchmarks/sts2/normalization.py) contains the
  comparison functions from `tools/rustdiff/combat_diff.py` and `run_diff.py`.
  See [Qiyue Chen's MIT license](LICENSE).
* [sts2-core](vendor/sts2-core), [sts2-content](vendor/sts2-content) and
  [sts2-srchash](vendor/sts2-srchash) come from AlphaDefect's modified copy of
  [Spire Mentor](https://github.com/tfriedel/spire-mentor/tree/8786e93b77a9762d475db80c725f2f0cb43ea00b)
  at `8786e93b77a9762d475db80c725f2f0cb43ea00b`.
  The [original provenance](vendor/UPSTREAM.md) and [Thomas Friedel's MIT license](vendor/LICENSE)
  record that earlier import. The license excludes quoted decompiled game code.
  This import omits comment blocks containing such excerpts or apparent C# expressions.
* The [upstream notice](https://github.com/hmty-CHEN/AlphaDefect-Public/blob/51b6ccba61d181740a040be0d76874a8f72ad544/NOTICE.md)
  describes the game-derived catalogs. The vocabulary, automatic relic list,
  exported observation tables and evaluation snapshots stay outside Git.

## Changes in AlphaArena

The former [engine patch](https://github.com/NathanaelRea/AlphaArena/blob/5eefb01af507e245b6855cf9a253001e0a768407/benchmarks/sts2/engine.patch)
is applied directly, including the campaign and Act 3 fixes. The adapter uses
the library in place of upstream's standalone server. Keep the upstream crate
paths when comparing revisions. Review upstream changes against this source and
run the [live comparison](../../benchmarks/sts2/README.md#check-against-the-installed-game)
before changing the engine or catalog version.

The import omits the optional native allocator, two tests requiring the absent
MCTS crate, and the standalone failure-shrinking tool. Integration fixtures
initialize the extra combat fields and use the current energy type. The orb-slot
test accounts for the ten-slot limit. The 48 properties that previously relied on
Hegel use deterministic Rust samples, preserving their assertions without an
external test server or automatic installer. The samples do not shrink failures.
The source-hash tests use private temporary directories.

## Security and verification

The four engine crates forbid unsafe Rust. The build scripts for
[sts2-core](vendor/sts2-core/build.rs) and [sts2-content](vendor/sts2-content/build.rs)
compute source identifiers from local files.
These identifiers detect stale builds. The [setup script](../../benchmarks/sts2/prepare.sh)
checks SHA-256 digests for the four external files before installing them.
The engine does not fetch code during setup. Cargo resolves registry dependencies
through the checked-in lockfiles.

The initial review found no bundled executables or opaque payloads in the
import. The Linux adapter's registry dependencies were checked against the
locked archive checksums. The engine, adapter and root lockfiles were updated
to `serde_json` 1.0.157 to address RustSec advisories
[0649](https://rustsec.org/advisories/RUSTSEC-2026-0649.html),
[0650](https://rustsec.org/advisories/RUSTSEC-2026-0650.html) and
[0659](https://rustsec.org/advisories/RUSTSEC-2026-0659.html).
The source review and advisory scan cover the import at that point in time.

The [native interface](../../crates/aa-sim/src/capi.rs) runs in the trainer
process and relies on the host to supply valid pointers and buffer lengths.
Use trusted local practice files, replay archives and .NET hosts. Keep diagnostic
pipes and sockets local. The verifier starts the selected host and simulator
executables and reads snapshots and decompressed replays into memory.

From the repository root, after preparing the data, run the adapter tests in
the build guide and these additional checks. The last three require
[cargo-audit](https://rustsec.org/).

```bash
cargo check --locked --manifest-path games/sts2/Cargo.toml --workspace --all-targets
cargo test --locked --manifest-path games/sts2/Cargo.toml -p sts2-srchash
cargo audit --deny warnings --file games/sts2/Cargo.lock
cargo audit --deny warnings --file benchmarks/sts2/Cargo.lock
cargo audit --deny warnings --file Cargo.lock
```

The upstream rule suites have [known failures](../../benchmarks/sts2/README.md#local-results-on-v01111-build-cc1f9462).
Compare their single-threaded results separately from the adapter tests.
Some upstream integration tests also refer to fixtures outside this release.

```bash
cargo test --locked --release --manifest-path games/sts2/Cargo.toml \
  -p sts2-core -p sts2-content --lib --no-fail-fast -- --test-threads=1
```
