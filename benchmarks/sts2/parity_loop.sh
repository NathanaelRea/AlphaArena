#!/usr/bin/env bash
# parity_loop.sh RUN_DIR PARITY_DIR [HOURS] [AUTOFIX_DIR] : run a parity cycle every HOURS hours
# (default 2) until PARITY_DIR/STOP exists; with AUTOFIX_DIR, keep autofix.py running beside it,
# which fixes the differences the cycles find. Run from the repository root with AA_STS2_ROOT
# set. Touch PARITY_DIR/NOW to start a cycle at once.
set -uo pipefail
run=$1 dir=$2 hours=${3:-2} autofix=${4:-}
export PATH="$PWD/.venv/bin:$PATH"
mkdir -p "$dir"
wait_s=$(python3 -c "print(int($hours * 3600))")
last=$(stat -c %Y "$dir/history.jsonl" 2>/dev/null || echo 0)
fixer=
keep_fixing() {  # autofix.py runs across cycles; start it again if it has gone
  if [ -n "$autofix" ] && [ ! -e "$autofix/STOP" ] && { [ -z "$fixer" ] || ! kill -0 "$fixer" 2>/dev/null; }; then
    python3 benchmarks/sts2/autofix.py "$dir" "$autofix" >> "$dir/loop.log" 2>&1 &
    fixer=$!
  fi
}
while [ ! -e "$dir/STOP" ]; do
  keep_fixing
  end=$(( last + wait_s ))
  while [ "$(date +%s)" -lt "$end" ] && [ ! -e "$dir/STOP" ] && [ ! -e "$dir/NOW" ]; do
    keep_fixing
    sleep 20
  done
  [ -e "$dir/STOP" ] && break
  rm -f "$dir/NOW"
  python3 benchmarks/sts2/parity.py "$run" "$dir" >> "$dir/loop.log" 2>&1
  last=$(date +%s)
done
