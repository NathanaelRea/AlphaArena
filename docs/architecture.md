# AlphaArena architecture

How the code is laid out and how the parts talk. Requirements are in `docs/PRD.md`; the simulator
contract is `docs/protocol.md`; the config file is `docs/config.md`.

## Layout

```
src/alphaarena/
  schema.py        Schema parsing, validation, hash; frame buffer layout (allocate_buffers)
  frames.py        Binary (P2) and JSON (P5) frame codecs, validate_row
  config.py        Game config dataclasses, TOML loading, dotted overrides
  cli.py           `alphaarena <command>` entry point; each command lives in its own module
  sim/             Talking to simulators
    backend.py       Backend implementations: PyO3 module, C library (ctypes), socket/pipe client, JSON-frames wrapper
    vec.py           VecSim: one simulator instance + its frame buffers; the only API the rest of the code uses
    server.py        `alphaarena serve`: wrap an in-process simulator as a P4 socket/pipe server
    check.py         `alphaarena schema` / `alphaarena check`: validation, encoding parity, determinism, snapshots, seats and scores
    bench.py         `alphaarena bench`: steps per second, framework overhead per step
    pysim.py         The protocol's Python interface around a game written in Python (used by the toys)
    toy.py           toy_duel: a tiny single-player card duel (same interface as a PyO3 module) for tests
    toy_mp.py        toy_market: a small gem-trading game for 2 to 4 seats, for multiplayer tests and self-play
  model/
    inputs.py        InputSpec: the model's named inputs from schema + config (norms, dropped hint groups, extra action fields)
    batch.py         Frame buffer rows -> packed tensors (ragged; attention padded only within length groups)
    net.py           PolicyValueNet (M1, M2) and ragged-action helpers (log-softmax, sampling, entropy)
    checkpoint.py    Save/load with weights matched by name (M3) and the schema check (M4)
    device.py        Device choice, ROCm/CUDA feature checks and fallbacks, `alphaarena check-gpu`
  train/
    rollout.py       Trajectories (one per game and seat), rewards (terminal from the seat's score + shaping), GAE
    actor.py         Actor process: steps many games, batched inference per network, sends trajectories
    selfplay.py      Self-play (S1, S2): who plays each seat, the snapshot pool (learner files, actor networks)
    learner.py       PPO learner (T1): staleness limit, clipped ratios vs behaviour policy, EMA, guarded steps
    bridge.py        Remote actors over TCP (T3), weights and snapshot pool included
    run.py           `alphaarena train`: run directory, records, metrics, checkpoints, resume (T4)
  eval/
    play.py          Greedy / sampled / reference / random play on seed lists (E1), per-seed CSV (E3);
                     multiplayer: one evaluated seat (rotating) against fixed opponents (S3)
    sprt.py          Paired sequential probability ratio test (E2)
    compare.py       `alphaarena compare`
    background.py    Background evaluator during training (E4)
    sweep.py         `alphaarena sweep` (T5)
    league.py        `alphaarena league`: round-robin tables, Elo by maximum likelihood with bootstrap intervals (S4)
  hints/
    lookahead.py     Generic lookahead hints (H2)
  loop/              The improvement loop; docs/improvement-loop.md
    plateau.py       `alphaarena plateau`: plateau detection over eval.jsonl (L1); training marks it as it goes
    report.py        `alphaarena report`: mistake report from four sources, with readable replays (L2, L3)
    render.py        States and actions as text and JSON from the schema alone (L3)
    trial.py         `alphaarena trial`: hint trials, two branches from a checkpoint, compared with E2 (L4, L5)
crates/aa-sim/       Shared Rust crate for writing simulators: Game trait, frame writer, batched Sim, PyO3/C ABI macros, P4 server
games/deckbuilder/   Example game: single-player deckbuilder run (module `aa_deckbuilder`)
games/solitaire/     Example game: Klondike solitaire, draw 1 or 3 (module `aa_solitaire`)
games/hextrade/      Example game: original hex trading game for 3-4 seats, self-play (module `aa_hextrade`)
configs/             One TOML config per game
tests/               pytest
third_party/alphadefect/   AlphaDefect sources at 51b6ccb, unchanged, for reference (see NOTICE.md)
```

## Data flow

1. `sim.make_sim(cfg, n_envs)` loads the simulator named in `[simulator]`, reads its schema and returns a
   `VecSim`. `VecSim` owns frame buffers from `schema.allocate_buffers` and fills them with
   `observe(env_ids)` (row `i` = `env_ids[i]`), whatever the backend.
2. `model.inputs.InputSpec.build(schema, cfg)` decides the model's inputs: every schema field not dropped by
   `[model.fields]` or `[hints] disable_groups`, plus extra action fields (lookahead hints, named `la_*`).
   Every input has a stable string name; checkpoints store those names.
3. `model.batch.make_batch(spec, bufs, rows, extra_action_fields=None)` turns rows of frame buffers into a
   packed batch: all entities of all rows concatenated, all actions concatenated, with per-row offsets.
4. `PolicyValueNet(spec, cfg.model)` returns one logit per legal action (packed) and one value per row.
5. Training (`alphaarena train`, `train/run.py`): the learner process starts `train.n_actors` actor processes
   (and accepts remote actors through the bridge). Each actor steps `train.envs_per_actor` games in one
   `VecSim`; every step it groups the games by who plays the acting seat, runs each network once on its
   group (`make_batch` + `PolicyValueNet`), samples, and steps all games together. It keeps the current
   policy's decisions (packed frames, actions, behaviour log-probs, values, policy version) and sends them as
   a `TrajBatch` of per-seat trajectories in segments of at most `train.segment_steps` decisions while the
   game goes on, each cut segment bootstrapped from the value estimate (and frame) of the seat's next
   decision; the game's end sends each seat's rest with its score and outcome scalars.
   The learner computes rewards and GAE per trajectory, runs PPO on the fresh steps, and publishes the new
   weights (a file actors poll between steps, so collection never waits for the learner); every
   `checkpoint_every` updates it saves a checkpoint.
6. Evaluation (`alphaarena eval`, `eval/play.py`), sweeps, hint trials and the mistake report are all built
   on `VecSim` + `PolicyValueNet`; `play()` takes any `Player` (checkpoint, random, reference) for the
   evaluated seat and another for the other seats. The mistake report plays its own games so it can record
   every decision, snapshot it, and play alternatives out (the lookahead hints' continuation engine for
   per-action values, full rollouts for the reference bot's choices); a hint trial runs `alphaarena train`
   twice from one checkpoint in child processes and `compare()` on the results.

```
 learner (run.py)                                   actor processes (actor.py), local or remote (bridge.py)
 ┌──────────────────────────────┐   weights.pt      ┌───────────────────────────────────────────────┐
 │ Learner: PPO on fresh steps  │ ─ + pool list ──▶ │ current net │ snapshot nets │ reference bot   │
 │ SnapshotPool: pool/vN.pt     │ ─ pool/vN.pt ───▶ │      └─ one batch per network per step ─┘     │
 │ metrics, checkpoints         │ ◀─ TrajBatch ──── │ VecSim: envs_per_actor games, seats assigned  │
 └──────────────────────────────┘   (current seats) └───────────────────────────────────────────────┘
```

Multiplayer games (P8, PRD 5.7). A game has `sim.players[env]` seats (the `players` setting). Every
frame names its acting seat, `bufs["to_play"][row]`, and is encoded from that seat's perspective: other
seats are numbered relative to it and their hidden state is only in privileged fields, which reach the
value head, never the policy. So one network plays every seat unchanged, and its value is the actor's.
`step` applies the acting seat's choice; the next decision point may belong to any seat, including one
asked to answer another's move. At the end `StepResult.scores[i, seat]` and `scalars[i, seat]` hold each
seat's outcome. `PackedFrames.to_play` keeps the acting seat of every step, so a game's steps split into
one trajectory per seat, each rewarded from that seat's own score; the other seats' moves are part of its
environment. A single-player game is the case of one seat (`to_play` always 0).

Self-play (PRD S1, S2; `train/selfplay.py`, `[selfplay]` in the config). When an actor resets a training
game it assigns every seat a player: one seat, chosen uniformly, is always the current policy; each other
seat is the current policy, a past snapshot or the reference bot, drawn with the config's weights (all
snapshot seats of a game play the actor's active snapshot, drawn from the pool again with every new
weights version, so only a few networks run per step). Every step, the games whose acting
seat is the current policy form one batch for the current network, those of each snapshot one batch for
that snapshot's network, and reference-bot seats get `sim.reference_actions`. Only the current policy's
decisions are kept, tagged with game and seat; when a game ends they become one trajectory per current
seat (a seat that never acted has an empty one, counted in the statistics), with the seat's own score and
scalars, and which kinds of players held the other seats (for `score_by_opponent` in the metrics). The
learner adds its weights to the pool at version 0 and every `snapshot_every` updates (files in
`run_dir/pool/`, the newest `pool_size` kept, listed in every published weights file and saved in
`latest.pt`); actors load the snapshots the list names and drop one only when no running game uses it.
Evaluation (S3) seats the evaluated player in seat `seed % players` and a fixed opponent in the others.

## Conventions

- Python 3.12, NumPy, PyTorch. Code runs on ROCm and CUDA and falls back to CPU; no CUDA-only calls
  without a fallback (`model/device.py` holds the checks).
- Every command writes what it did as JSON or CSV into a directory, so agents can run the loop unattended.
- A run directory records the config, schema hash, git commit and seeds (`run.json`).
- Files adapted from AlphaDefect carry this header line:
  `# Adapted from AlphaDefect (https://github.com/hmty-CHEN/AlphaDefect-Public, MIT, (c) 2026 Qiyue Chen), <file> at 51b6ccb.`
- Tests: `uv run pytest` (`-m "not slow"` skips the longer training tests). After changing a game's Rust code:
  `uv sync --reinstall-package aa-deckbuilder` (or `aa-solitaire`, `aa-hextrade`).
