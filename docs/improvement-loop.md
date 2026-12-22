# The improvement loop

How a person or an agent finds what a trained model is missing, proposes a hint, and keeps it only if a
paired test says it helps (PRD 5.8, L1–L5). Three commands, all in `src/alphaarena/loop/`; their settings
are `[loop]` in the game's config (docs/config.md). Build first with `uv run aa build`; `./alphaarena` runs
`target/release/alphaarena`.

```
train ──▶ plateau? ──▶ report ──▶ read the report ──▶ propose a hint ──▶ trial ──▶ decision ──▶ approval
  ▲                                                                                   │
  └──────────────────────── continue training (with the hint, once approved) ─────────┘
```

## Rules for unattended use (L5)

- No command prompts. Paths are deterministic (no timestamps): give `--out` or use the defaults below.
- Use the JSON files for automation. The console summarizes the result.
- Exit code 0 means the command did its job (whatever it found); 1 means it failed (message on stderr).
- `alphaarena trial` is resumable: run the same command again after an interruption.
- No command edits a config. A hint joins `configs/<game>.toml` only after a person approves the trial's
  `patch.toml`. An agent stops there and asks.
- Run from the repository root, so the configs' relative library paths (`target/release/libaa_<game>.so`)
  resolve.

## 1. Train, and watch for a plateau (L1)

```
./alphaarena train CONFIG --run-dir RUN
./alphaarena plateau RUN --json RUN/plateau-now.json
```

The background evaluator (`[eval] background = true`) appends to `RUN/eval.jsonl` and records the plateau
status of each evaluation (`plateau` in its line). `[loop] plateau_stop = true` stops the run on a plateau.

`status` is `plateau` (the improvement over `plateau_window` updates is below `plateau_margin` with 95%
confidence), `improving`, `unclear` (too noisy to tell) or `insufficient` (not enough evaluations). Act on
`plateau` only; `since` says from which version. A plateau is the cue for a report.

## 2. Mistake report (L2, L3)

```
./alphaarena report CONFIG --checkpoint RUN/best/best.aa --out RUN/report
```

Plays `[loop] report_games` held-out games (multiplayer: one seat rotating, against the reference bot;
`--opponent self` for self-play) and ranks the model's likely mistakes from four sources: the value falls
after a choice (`value_drop`), a short lookahead prefers another action (`lookahead`), a likely win was lost
(`confident_win`), the reference bot's choice does better when both are played out (`reference_bot`).

| File | Holds |
|---|---|
| `report.json` | games and result; each source's availability, rule and count; `items` (ranked; each with its sources' evidence and a replay: state, every legal action with probability and lookahead value, the action taken, the bot's choice, the next decisions); `by_source` (every flagged decision per source) |
| `report.md` | the same as text, generated from `report.json` |
| `decisions.jsonl` | every decision recorded: value, implied win chance, value drop, probabilities, lookahead values, the bot's choice |

## 3. Read the report, propose a hint

Look for a pattern across items. Review the same kind of state (an entity type, a phase, an action
type) misplayed in several games, an item flagged by several sources, the lookahead's or the bot's choice
winning where the model's lost. A proposal is one of:

- a lookahead hint switched on or reshaped: `--set hints.lookahead.enabled=true` (with `hints.lookahead.*` keys);
- a hint group switched on or off: `--set 'hints.disable_groups=[]'`, `--set 'hints.disable_groups=["previews"]'`;
- a new simulator version or config that adds a game-specific field: `--config-with OTHER.toml` (new fields load
  into the checkpoint at zero weights).

## 4. Hint trial (L4)

Keep every trial on validation seeds. After all decisions and approvals, use the
[final scoring commands](../README.md#final-scoring) with the selected config and checkpoint.
Using test scores to choose a hint would bias the reported result.

```
./alphaarena trial CONFIG --checkpoint RUN/checkpoints/latest.aa --name NAME --set KEY=VALUE ...
```

Both branches train on from the checkpoint for `[loop] trial_updates` updates with the same seeds, one with
the proposal and one without; then the paired SPRT (`alphaarena compare`, `[sprt]`) compares the two final
checkpoints on the held-out seeds. `--set-both` changes both branches (such as more held-out seeds).

| File (`runs/trials/NAME/`) | Holds |
|---|---|
| `trial.json` | the proposal and its config diff, the start checkpoint, both branches, the comparison, `decision` and `reason`, `approval` |
| `proposal/`, `baseline/` | the branches' run directories (`metrics.jsonl`, `checkpoints/`) |
| `compare/` | `summary.json`, `a.csv` (proposal), `b.csv` (baseline) |
| `entry.md` | the readable entry |
| `patch.toml` | only for `keep`: the config keys the proposal changes |
| `[loop] log` (default `hints/decisions.jsonl`) | One JSON record per decided trial |

## 5. Decision and approval (L5)

`decision` is `keep` (the test accepts that the proposal is better by `[sprt] delta`), `reject` (not better by
`delta`) or `undecided` (the test ran out of games: more held-out seeds, a larger `delta` or longer branches).
For `keep`, `approval.needed` is true: show the person `entry.md` and `patch.toml` and ask. Once applied to
the config, continue training from the proposal branch (`--resume runs/trials/NAME/proposal`) or the old run.

## A full pass on the deckbuilder

The M6 pass (PRD milestones M5, M6): an M4 baseline, its report, the M5 trial of `configs/deckbuilder.toml`'s
`[hints.lookahead]` block against it, then one hint proposed from the report, from the repo root. Checkpoints
from runs made before the native port (`.pt`) do not load; start from a new baseline.

```
# M4 baseline: settings sweep, then a long run of the winner (background evaluation on)
./alphaarena sweep configs/deckbuilder.toml --out runs/m4/sweep
./alphaarena train runs/m4/sweep/best.toml --run-dir runs/m4/baseline
./alphaarena plateau runs/m4/baseline --json runs/m6/plateau.json

# report on its best checkpoint
./alphaarena report runs/m4/sweep/best.toml --checkpoint runs/m4/baseline/best/best.aa --out runs/m6/report

# M5 trial: the [hints.lookahead] block switched on, against the M4 baseline (2000 held-out seeds give the
# test room to decide delta = 0.03; the config has 500)
./alphaarena trial runs/m4/sweep/best.toml --checkpoint runs/m4/baseline/checkpoints/latest.aa \
    --name m5-lookahead --set hints.lookahead.enabled=true --set-both seeds.eval_count=2000 \
    --out runs/m6/trial-m5-lookahead

# a hint proposed from runs/m6/report/report.md, the same way, e.g. a group switched off:
./alphaarena trial runs/m4/sweep/best.toml --checkpoint runs/m4/baseline/checkpoints/latest.aa \
    --name NAME --set KEY=VALUE --set-both seeds.eval_count=2000 --out runs/m6/trial-NAME
```

The decisions land in `[loop] log` (`hints/decisions.jsonl`). If an M4 baseline run already
exists, skip the first two commands and point `--checkpoint` and CONFIG at it.
