#!/usr/bin/env bash
# Automated checks for versioned benchmark suite (#7) and cross-game validation harness (#25).
set -euo pipefail

python3 benchmarks/run_benchmarks.py validate
python3 -m unittest tests/test_benchmarks.py -v

if [[ -f benchmarks/summaries/quick_baselines.json ]]; then
    python3 benchmarks/run_benchmarks.py compare \
        benchmarks/summaries/quick_baselines.json \
        benchmarks/summaries/quick_baselines.json \
        --fail-on-regression >/dev/null
fi

echo "Benchmark suite and cross-game harness tests passed"
