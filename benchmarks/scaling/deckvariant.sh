#!/usr/bin/env bash
# Build a rule variant without replacing the baseline shared library or config.
set -euo pipefail
case ${1:-both} in
    cap) features=turn-cap ;;
    sidestep) features=exhaust-sidestep ;;
    recall) features=exhaust-recall ;;
    both) features=exhaust-sidestep,exhaust-recall ;;
    *) echo "expected sidestep, recall, both or cap" >&2; exit 2 ;;
esac
dir=target/${features/,/-}
cargo test --locked --lib --target-dir "$dir" -p aa-deckbuilder --features "$features"
cargo build --locked --release --lib --target-dir "$dir" -p aa-deckbuilder --features "$features"
sed "s|^library = .*|library = \"$dir/release/libaa_deckbuilder.so\"|" configs/deckbuilder.toml > "$dir/deckbuilder.toml"
sha256sum "$dir/release/libaa_deckbuilder.so" target/release/libaa_deckbuilder.so
