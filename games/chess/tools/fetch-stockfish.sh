#!/usr/bin/env bash
# Downloads the official Stockfish 17.1 Linux x86-64 (AVX2) build into target/stockfish/ (git-ignored),
# where the chess simulator looks for it. Optional: any Stockfish on PATH or in $AA_CHESS_STOCKFISH works,
# but results quoted in docs/chess.md are for this build.
set -euo pipefail
root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../../.." && pwd)
dest="$root/target/stockfish"
url=https://github.com/official-stockfish/Stockfish/releases/download/sf_17.1/stockfish-ubuntu-x86-64-avx2.tar
sha=09e953222dbe80aaea5c33dab265413b295cb8376418445c877708c61e31987d
mkdir -p "$dest"
tmp=$(mktemp -d)
trap 'rm -rf -- "$tmp"' EXIT
curl -fsSL -o "$tmp/sf.tar" "$url"
echo "$sha  $tmp/sf.tar" | sha256sum -c - >/dev/null
tar -xf "$tmp/sf.tar" -C "$tmp"
rm -rf "$dest/sf17.1"
mv "$tmp/stockfish" "$dest/sf17.1"
ln -sfn sf17.1/stockfish-ubuntu-x86-64-avx2 "$dest/stockfish"
echo "uci" | "$dest/stockfish" | grep -m1 '^id name'
echo "installed $dest/stockfish"
