#!/usr/bin/env bash
# parity_loop.sh RUN_DIR PARITY_DIR [HOURS] [AUTOFIX_DIR] : run a parity cycle every HOURS hours
# (default 3.5) until PARITY_DIR/STOP exists; with AUTOFIX_DIR, hand each cycle's differences to
# autofix.py, run after run, until none are left untried or the next cycle is due. Run from the repository root with AA_STS2_ROOT set. Touch PARITY_DIR/NOW to start
# a cycle at once.
set -uo pipefail
run=$1 dir=$2 hours=${3:-3.5} autofix=${4:-}
export PATH="$PWD/.venv/bin:$PATH"
mkdir -p "$dir"
wait_s=$(python3 -c "print(int($hours * 3600))")
last=$(stat -c %Y "$dir/history.jsonl" 2>/dev/null || echo 0)
backlog=1
while [ ! -e "$dir/STOP" ]; do
  end=$(( last + wait_s ))
  while [ "$(date +%s)" -lt "$end" ] && [ ! -e "$dir/STOP" ] && [ ! -e "$dir/NOW" ]; do
    # Between cycles, keep handing the latest cycle's untried differences to autofix.py.
    if [ -n "$autofix" ] && [ "$backlog" = 1 ]; then
      python3 benchmarks/sts2/autofix.py "$dir" "$autofix" >> "$dir/loop.log" 2>&1
      [ $? -eq 3 ] && backlog=0
    fi
    sleep 20
  done
  [ -e "$dir/STOP" ] && break
  rm -f "$dir/NOW"
  python3 benchmarks/sts2/parity.py "$run" "$dir" >> "$dir/loop.log" 2>&1
  last=$(date +%s)
  backlog=1
done
