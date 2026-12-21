#!/bin/sh
# Starts the Catanatron adapter (docs/catanatron.md) from its own environment, games/catanatron/.venv.
#   games/catanatron/run.sh --stdio | --socket PATH [--once]
set -eu
dir=$(dirname "$(readlink -f "$0")")
python="$dir/.venv/bin/python"
if [ ! -x "$python" ]; then
    echo "catanatron adapter: $dir/.venv is missing. Install the optional dependency with:" >&2
    echo "    uv sync --locked --project games/catanatron" >&2
    exit 127
fi
# -P: do not put the working directory on the import path. A fixed hash seed keeps the order of the
# library's sets, and so its bots' tie-breaks, the same in every process.
export PYTHONHASHSEED=0
export PYTHONPATH="$dir"
exec "$python" -P -m aa_catanatron.server "$@"
