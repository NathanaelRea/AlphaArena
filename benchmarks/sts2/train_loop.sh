#!/usr/bin/env bash
# Keeps the long run training, on the ascension mix curriculum.py picks.
#   train_loop.sh RUN_DIR      (run from the repository root; resumes RUN_DIR if it has a checkpoint)
# The trainer is restarted, resuming from its checkpoint, whenever it exits or the
# mix changes (checked every 10 minutes). Old checkpoints are pruned at each check
# (prune_checkpoints.py keeps every 500th and the last 20). Stop for good: touch RUN_DIR/STOP.
set -u
run=$1
export PATH="$PWD/.venv/bin:$PATH"
here=benchmarks/sts2

# RUN_DIR/throttle holds a percentage (1-99): the trainer and its actors run that share of every
# 20 seconds and are paused for the rest, which leaves the GPU and CPU to other work. No file,
# or 100, runs flat out. A change takes effect within 20 seconds.
throttle() {
  local pct on
  pct=$(cat "$run/throttle" 2>/dev/null)
  case "$pct" in ''|*[!0-9]*) pct=100 ;; esac
  if [ "$pct" -ge 100 ] || [ "$pct" -lt 1 ]; then sleep 5; return; fi
  on=$(( (20 * pct + 50) / 100 ))
  sleep "$on"
  kill -STOP -- -$pid 2>/dev/null
  sleep $(( 20 - on ))
  kill -CONT -- -$pid 2>/dev/null
}

while [ ! -e "$run/STOP" ]; do
  mix=$(python3 $here/curriculum.py "$run")
  echo "curriculum $(date): $mix" >> "$run.log"
  if [ -e "$run/checkpoints/latest.aa" ]; then where="--resume $run"; else where="--run-dir $run"; fi
  # RUN_DIR/train.args: extra arguments for this run, read at each start. Touch RUN_DIR/RESTART
  # to apply a change at once.
  extra=$(cat "$run/train.args" 2>/dev/null)
  setsid target/release/alphaarena train $here/train.toml $where --set "settings.train.ascension=$mix" $extra >> "$run.log" 2>&1 < /dev/null &
  pid=$!
  while kill -0 $pid 2>/dev/null; do
    poll=$(( SECONDS + 600 ))
    while [ $SECONDS -lt $poll ]; do
      kill -0 $pid 2>/dev/null || break
      [ -e "$run/STOP" ] || [ -e "$run/RESTART" ] && break
      throttle
    done
    python3 $here/prune_checkpoints.py "$run/checkpoints" > /dev/null 2>&1
    if [ -e "$run/STOP" ] || [ -e "$run/RESTART" ] || [ "$(python3 $here/curriculum.py "$run")" != "$mix" ]; then
      rm -f "$run/RESTART"
      kill -INT $pid 2>/dev/null
      wait $pid
    fi
  done
  wait $pid 2>/dev/null
  echo "trainer exited at $(date)" >> "$run.log"
  sleep 5
done
