#!/usr/bin/env bash
# Stage only external data. Cargo never downloads game data or patches source.
set -euo pipefail
cd "$(dirname "$0")/../.."
repo=${1:-${ALPHADEFECT_ROOT:-}}
revision=51b6ccba61d181740a040be0d76874a8f72ad544
target=runs/sts2-data
if [[ -L "$target" ]]; then
    echo "Refusing symlinked data directory at $target" >&2
    exit 1
fi
mkdir -p "$target"
tmp=$(mktemp -d "$target/.prepare-XXXXXXXX")
trap 'rm -rf "$tmp"' EXIT

stage() {
    local path=$1 hash=$2 name=${1##*/}
    if [[ -f "$target/$name" && ! -L "$target/$name" ]] &&
        echo "$hash  $target/$name" | sha256sum --check --status; then
        return
    fi
    if [[ -n "$repo" ]]; then
        git -C "$repo" cat-file blob "$revision:$path" > "$tmp/$name"
    else
        curl -q --fail --silent --show-error --proto '=https' --retry 3 \
            --max-filesize 2097152 --max-time 60 \
            "https://raw.githubusercontent.com/hmty-CHEN/AlphaDefect-Public/$revision/$path" \
            --output "$tmp/$name"
    fi
    echo "$hash  $tmp/$name" | sha256sum --check
    mv -T "$tmp/$name" "$target/$name"
}

stage game-v0.111.0/engine/catalog/vocab.txt 70b9ed220cf6a7471b4d5f1916b1af4fe10ebe3c3355689eab2d03612f2c9af6
stage game-v0.111.0/engine/catalog/no_downside_relics.txt 66a465343a09b5e48675816631a83e31320fa0193d992ffa9f198aead4339935
stage rust-engine/crates/sts2-serve/src/obs/tables.json 4b981f7a3d7b66f64d5961dbbadaad541c021aebc488d96ed1908a4d03c7c3b4
stage data/exams/boss3_exam.json eccb87324251980e390325300a568a9007240a3ab13b2f465b4256db790084ae
