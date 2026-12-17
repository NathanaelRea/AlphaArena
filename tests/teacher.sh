#!/usr/bin/env bash
# Black-box checks of the teacher and distillation commands on the toy games.
set -euo pipefail
dir=$(mktemp -d)
trap 'rm -rf -- "$dir"' EXIT
toy=configs/toy.toml
quick=(--set eval.max_steps=200)
for cmd in teacher-collect teacher-check teacher-rank teacher-select clone distill-compare; do
    ./alphaarena "$cmd" --help | grep -q usage
done

# Teacher-state demonstrations round-trip, and a tampered file is rejected.
./alphaarena teacher-collect "$toy" --teacher reference --games 8 --out "$dir/demos.jsonl" "${quick[@]}"
./alphaarena teacher-check "$toy" --data "$dir/demos.jsonl" --json "$dir/check.json"
jq -e '.labeled > 0 and .labeled == .records and .header.split == "train"' "$dir/check.json" >/dev/null
sed '2s/"seed":[0-9]*/"seed":3/' "$dir/demos.jsonl" > "$dir/eval-seed.jsonl"
if ./alphaarena teacher-check "$toy" --data "$dir/eval-seed.jsonl" 2>/dev/null; then exit 1; fi
if ./alphaarena teacher-check "$toy" --data "$dir/demos.jsonl" --set teacher.information=public 2>/dev/null; then exit 1; fi
if ./alphaarena train "$toy" --set distill.weight=1 --run-dir "$dir/none" 2>/dev/null; then exit 1; fi

# Cloning, then hybrid PPO enabled with --set only.
./alphaarena clone "$toy" --data "$dir/demos.jsonl" --run-dir "$dir/clone" --epochs 2
jq -se 'length == 2 and .[1].epoch == 2' "$dir/clone/clone.jsonl" >/dev/null
small=(--set train.steps_per_update=64 --set train.minibatch=32 --set train.epochs=1 --set eval.background=false)
./alphaarena train "$toy" --run-dir "$dir/hybrid" --resume "$dir/clone" "${small[@]}" --set train.total_updates=2 \
    --set "distill.data=[\"$dir/demos.jsonl\"]" --set distill.weight=0.5 --set distill.labels_per_minibatch=8
jq -se 'length == 2 and all(.[]; .imitation_weight == 0.5 and .imitation_labels > 0 and (.teacher_agreement | type) == "number")' \
    "$dir/hybrid/metrics.jsonl" >/dev/null
./alphaarena train "$toy" --run-dir "$dir/plain" "${small[@]}" --set train.total_updates=1
jq -se 'all(.[]; has("imitation_weight") | not)' "$dir/plain/metrics.jsonl" >/dev/null

# Teacher ranking and label selection on the student.
./alphaarena teacher-rank "$toy" --student random --teacher reference --teacher random --teacher recorded:x \
    --out "$dir/rank" --set teacher.games=16 --set teacher.local_states=4 "${quick[@]}" >/dev/null
jq -e '.ranking[0].teacher == "reference" and .decision != "skip" and (.ranking | map(.status) | index("skipped")) != null' \
    "$dir/rank/teachers.json" >/dev/null
./alphaarena teacher-select "$toy" --student "$dir/clone" --teacher reference --strategies uniform,margin,critical \
    --budget 12 --games 4 --out "$dir/select" "${quick[@]}" >/dev/null
jq -e '(.strategies | map(.status)) == ["ran", "ran", "skipped"] and all(.strategies[:2][]; .labels <= 12)' \
    "$dir/select/selection.json" >/dev/null
jq -se 'all(.[]; (.probability >= 0 and .probability <= 1) and (.selected or (.abstention | type) == "string"))' \
    "$dir/select/margin.selection.jsonl" >/dev/null

# Equal-cost comparison, resumed from its state file.
compare=(--teacher reference --budget 1500 --unit steps --eval-games 20 --agreement-games 2 --out "$dir/cmp"
    "${quick[@]}" --set train.steps_per_update=256 --set train.minibatch=128 --set train.epochs=1
    --set teacher.label_budget=20 --set teacher.candidate_games=4)
./alphaarena distill-compare "$toy" "${compare[@]}" --arms ppo,clone >/dev/null
./alphaarena distill-compare "$toy" "${compare[@]}" --arms ppo,clone,hybrid,selective >/dev/null
jq -e '.arms | (keys == ["clone", "hybrid", "ppo", "selective"])
    and all(.[]; .student_only.games == 20 and .cost.unit == "steps" and (.teacher_agreement.agreement | type) == "number")
    and .clone.cost.generation == 1500 and (.hybrid.vs_ppo.n == 20)' "$dir/cmp/summary.json" >/dev/null
# A continuing arm charges only the additional steps after the supplied checkpoint.
./alphaarena distill-compare "$toy" --checkpoint "$dir/plain/checkpoints/latest.aa" \
    --teacher reference --unit steps --budget 64 --arms ppo --eval-games 4 --agreement-games 1 \
    --out "$dir/continue" "${small[@]}" >/dev/null
jq -e --slurpfile prior "$dir/plain/summary.json" '
    .arms.ppo | .train.version > $prior[0].version and
    .cost.training == (.train.env_steps - $prior[0].env_steps)' "$dir/continue/summary.json" >/dev/null
echo "Teacher CLI checks passed"
