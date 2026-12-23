#!/usr/bin/env bash
# Stage the exact public research engine in an isolated, ignored build directory.
set -euo pipefail
cd "$(dirname "$0")/../.."
repo=${1:-${ALPHADEFECT_ROOT:-"$HOME/repos/AlphaDefect-Public"}}
revision=51b6ccba61d181740a040be0d76874a8f72ad544
dir=benchmarks/sts2
mkdir -p runs
tmp=$(mktemp -d "runs/prepare-XXXXXXXX")
trap 'rm -rf "$tmp"' EXIT
git -C "$repo" archive "$revision" rust-engine data/exams/boss3_exam.json LICENSE NOTICE.md game-v0.111.0/engine/catalog/vocab.txt game-v0.111.0/engine/catalog/no_downside_relics.txt | tar -x -C "$tmp"
mv "$tmp/game-v0.111.0/engine/catalog" "$tmp/catalog"
git apply --directory="$tmp/rust-engine" "$dir/engine.patch"
cp "$dir/modules.rs" "$tmp/rust-engine/crates/sts2-serve/src/lib.rs"
# Cargo needs an explicit workspace when a path dependency lives under another workspace.
sed -i '/^\[package\]/a workspace = "../.." ' "$tmp"/rust-engine/{vendor/sts2-*,crates/sts2-serve}/Cargo.toml
target=runs/aa-sts2-upstream
if [[ -e $target && ! -f $target/.prepared ]]; then
    echo "Refusing to replace an unmanaged directory at $target" >&2
    exit 1
fi
echo "$revision" > "$tmp/.prepared"
rm -rf "$target"
mv "$tmp" "$target"
