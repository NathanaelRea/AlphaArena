# AlphaArena architecture

How the code is laid out and how the parts talk. Requirements are in `docs/PRD.md`; the simulator
contract is `docs/protocol.md`; the config file is `docs/config.md`.

The native runtime uses Mojo 1.2 for learning and inference and Rust for games and I/O.
It can run independently of Python and PyTorch. Simulators expose a C interface, an in-tree
Mojo module, or a pipe or socket server. The optional [experiment driver](optimizer.md)
and [benchmark harness](benchmarks.md) use the Python standard library to coordinate
native subprocesses.

## Building and running

```
uv sync                # optional, uv run syncs automatically
uv run aa build        # the Rust games and aa-io, and the CLI: target/release/alphaarena
uv run aa test         # the test suite
uv run aa tools        # the games' measurement scripts: target/release/<game>-<name> (games/*/README.md)
uv run alphaarena optimize CONFIG --budget-hours 1   # coordinates native jobs from Python
```

The command names are the same as before the port (`schema`, `check`, `bench`, `serve`, `train`, `eval`,
`compare`, `league`, `plateau`, ...). A Rust game is loaded from `target/release/libaa_<game>.so`, so
`uv run alphaarena` checks for changes before launching the CLI.

## Layout

```
src/alphaarena/
  data.mojo        Json (backed by aa-io), Frame, Entities, Outcome, Rng, command-line Args, file helpers
  config.mojo      Config defaults, TOML loading, dotted --set overrides, validation
  curriculum.mojo  `[selfplay]` opponent kinds, curriculum stages and their validation
  schema.mojo      Schema validation and hash
  frames.mojo      Binary (P2) and JSON (P5) frame codecs, frame validation
  sim/             Talking to simulators
    __init__.mojo    Sim: one simulator instance with n envs, whatever the backend; the only API the rest uses
    backend.mojo     NativeLibrary: a Rust game's C interface (protocol 5.3) loaded from its .so
    transport.mojo   Message streams of protocol 6: a pipe to a child process or a Unix socket
    server.mojo      `alphaarena serve`: any Sim served over a socket or stdin/stdout (protocol 6)
    commands.mojo    `alphaarena schema`, `check`, `bench`, `serve`
    toy.mojo         toy_duel: a tiny single-player card duel, for tests and quick CPU runs
    toy_mp.mojo      toy_market: a small gem-trading game for 2 to 4 seats, for multiplayer tests
    game.mojo, rng.mojo   Helpers shared by the toy games
  model/
    __init__.mojo    Net: the policy/value network built from the schema, forward and backward, Adam, EMA,
                     checkpoint save/load (M1-M4)
    tape.mojo        Reverse-mode autodiff over CPU SIMD vectors
    checkpoint.mojo  Checkpoint file I/O, atomic replace
    gpu.mojo         Batched GPU engine: transformer, policy head and reference fields for a minibatch
  plan/            Sampled-world rollout, beam and MCTS players and teachers
  teacher/         Demonstrations, teacher selection, cloning, hybrid PPO and cost comparisons
  eval/
    commands.mojo    `alphaarena eval`, `compare`, `league`, `plateau`, `report`, `trial`
    play.mojo        Players (checkpoint, run directory, random, reference, planner), one game per seed (E1), seed
                     lists and the test split, per-seed CSV (E3); multiplayer: one evaluated seat (S3)
    sprt.mojo        Paired sequential probability ratio test (E2)
    compare.mojo     `alphaarena compare`
    sweep.mojo       Grid and random search, parallel trials and best config export
    league.mojo      `alphaarena league`: tables, Elo by maximum likelihood with bootstrap intervals (S4),
                     scores by seat, forgetting within a run and suggested opponent mixtures
    panel.mojo       Held-out opponent panel: worst shortfall and forgetting across evaluations
    background.mojo  Background evaluation of a training run's versions (E4)
    statistics.mojo  Wilson intervals, running means
  hints/
    lookahead.mojo   Generic lookahead hints (H2) from snapshot, continuation and restore
  features/
    history.mojo     Native bounded per-seat public history (`[history]`, docs/assistance.md)
    manifest.mojo    Assistance groups, train/eval mismatch flags and PPO recipe manifests
  train/
    run.mojo         `alphaarena train`: run directory, versions, checkpoints, resume (T4)
    pool.mojo        Opponent pool: snapshots and frozen checkpoints, sampling, provenance, results per member
    process.mojo     Local actor worker processes and the background evaluator process
    actor.mojo       Actor jobs: complete games with one weights version, seats assigned for self-play (S1, S2)
    rollout.mojo     Trajectories (one per game and seat), rewards (terminal from the seat's score + shaping), GAE
    learner.mojo     PPO update (T1): staleness limit, clipped ratios vs the behaviour policy, entropy schedule, EMA
    wire.mojo        Binary actor batch messages (embedded protocol frames), for local and remote actors
    bridge.mojo      Remote actors over TCP with HMAC authentication, `alphaarena actor` (T3)
    metrics.mojo     run.json and per-update metrics
  loop/              The improvement loop; docs/improvement-loop.md
    plateau.mojo     `alphaarena plateau`: plateau detection over eval.jsonl (L1)
    report.mojo      `alphaarena report`: mistake report with readable replays (L2, L3)
    render.mojo      States and actions as text from the schema alone (L3)
    trial.mojo       `alphaarena trial`: hint trials, two branches from a checkpoint, compared with E2 (L4, L5)
crates/aa-sim/       Shared Rust crate for writing simulators: Game trait, frame writer, batched Sim, C ABI macro, P4 server
crates/aa-io/        Static Rust library linked into the CLI: JSON and TOML parsing, sha256, file helpers
games/deckbuilder/   Example game: single-player deckbuilder run (target/release/libaa_deckbuilder.so)
games/solitaire/     Example game: Klondike solitaire, draw 1 or 3 (target/release/libaa_solitaire.so)
games/hextrade/      Example game: original hex trading game for 3-4 seats, self-play (target/release/libaa_hextrade.so)
games/chess/         Chess with opening books and optional Stockfish reference bots (target/release/libaa_chess.so)
configs/             One TOML config per game
optimizer/           Experiment driver
  scheduler.py       Control pilot, screening, promotions, frozen confirmation and deployment
  runner.py          Isolated native training and evaluation, cost reporting and receipts
  budget.py          Process groups, cancellation and persistent ledger
  store.py           Atomic artifacts, provenance and rebuildable SQLite index
  discovery.py       Simulator profiling, diagnoses and cross-game recommendations
  evidence.py        Native plateau, report and teacher screening integration
  recipes.py         Candidate overrides and disjoint validation seed sets
  validation.py      Paired estimates and deployment constraints
benchmarks/          Versioned cases, cross-game validation and reproducible summaries
tests/               Mojo, Python and shell tests (`uv run aa test`)
```

## Data flow

1. `Sim(cfg, n_envs)` reads `[simulator]` and opens the simulator: `capi` loads the game's shared library
   and calls `aa_new`; `pipe` starts the command and talks protocol 6 on its stdin/stdout; `socket`
   connects to a Unix socket; `mojo` runs one of the toy games in process. `sim.schema` is the schema as
   the simulator sent it. Every backend offers the same per-env calls: `reset(env, seed, settings)`,
   `frame(env)`, `step(env, action) -> Outcome`, `reference`, `describe`, `snapshot`, `restore`,
   `release`. Frames always travel in the binary format (or JSON with `frames = "json"`) and are decoded
   into a `Frame`: `to_play`, per entity type the ids and row-major fields, and the actions' types, ids,
   slots and fields.
2. `Net(schema, cfg)` builds the network from the schema: every entity and action field not dropped by
   `[model.fields]` or `[hints] disable_groups`. Every parameter has a stable name (such as
   `entity_type:card` or `slot:play_card.target`); checkpoints store those names.
3. `net.predict(frame)` returns one raw logit per legal action and one value. The forward pass records
   on a tape for the backward pass. It works on whole matrices: each entity type's rows are embedded
   at once (gathered tag, name and category rows, scalar fields times stacked projections), reference
   fields exchange messages by gathering and scattering rows, every transformer layer and the policy
   head are matrix products over all tokens or all actions, and attention is one product per head.
   CPU products use a blocked SIMD kernel against weights the net keeps transposed (`Net.refresh`
   rebuilds them after `update` and `load`). With a GPU device the learner runs the transformer,
   the policy head and the reference fields for a whole minibatch on the device
   (`model/gpu.mojo`), in a fixed order. The optional [GPU value head](config.md#model-the-network)
   pools tokens by privileged numeric features and category labels before applying the gate.
   Each label's embedding is projected once per device batch. These inputs and projections
   stay separate from the policy's public embeddings.
4. Training (`alphaarena train`) proceeds in versions. Actor jobs play games with the weights of one
   version and send back the current policy's decisions as binary frames, with behaviour log-probs,
   values and the version that chose them. An actor advances all of its live games one decision per
   round: it reads their frames in env order, runs the network seats' forward passes on several threads
   (`train.actor_threads`), then samples and steps each game in env order, so the games it plays do not
   depend on the thread count. Local actors are long-lived child processes of the same
   executable talking over pipes; remote actors (`alphaarena actor`) connect over TCP; both use the same
   binary batch format. Games are played to the end; each seat's returns are computed over its whole game and its
   steps are split into segments for learning. The learner runs PPO on them, updates the EMA, saves
   checkpoints (`checkpoints/latest.aa`, `checkpoints/v000001.aa`, ...) and keeps the snapshot pool for
   self-play. The background evaluator runs in its own low-priority child process and appends to
   `eval.jsonl`.
5. Evaluation (`alphaarena eval`, `eval/play.mojo`), comparisons and leagues are built on `Sim` and `Net`:
   a `Player` is a checkpoint (or a run directory, meaning its `checkpoints/latest.aa`), `random` or
   `reference`, and plays the evaluated seat while another `Player` plays the others.

Multiplayer games (P8, PRD 5.7). A game has as many seats as its `players` setting. Every frame names its
acting seat, `frame.to_play`, and is encoded from that seat's perspective: other seats are numbered
relative to it and their hidden state is only in privileged fields, which reach the value head, never the
policy. So one network plays every seat unchanged, and its value is the acting seat's. `step` applies the
acting seat's choice; the next decision point may belong to any seat, including one asked to answer
another's move. At the end `Outcome.scores[seat]` and `Outcome.scalars` (seat-major) hold each seat's
result. A game's steps split into one trajectory per seat, each rewarded from that seat's own score; the
other seats' moves are part of its environment. A single-player game is the case of one seat (`to_play`
always 0).

Self-play (PRD S1, S2; `[selfplay]` in the config). In a training game one seat is always the current
policy; each other seat is the current policy, a past snapshot, a frozen checkpoint, the reference bot or
random play, drawn with the config's weights, which curriculum stages (`curriculum.mojo`) change by
version. Only the current policy's decisions are trained on. Evaluation (S3) seats the evaluated
player in seat `seed % players` and a fixed opponent in the others.

## Conventions

- Mojo 1.2 (`uv sync`), Rust 2024 for the games and `aa-io`. The default device is CPU.
  Run `uv run aa test-gpu` to check a GPU before using `--set train.device=gpu`.
- Every command writes what it did as JSON or CSV, so agents can run the loop unattended.
- Checkpoints are AlphaArena's own format (`.aa`), not PyTorch's; `.pt` checkpoints from before the
  port cannot be loaded.
- Files adapted from AlphaDefect carry this header line:
  `# Adapted from AlphaDefect (https://github.com/hmty-CHEN/AlphaDefect-Public, MIT, (c) 2026 Qiyue Chen), <file> at 51b6ccb.`
- Tests: `uv run aa test`. After changing a game's Rust code: `uv run aa build` (or `cargo build --release -p
  aa-deckbuilder`, `aa-solitaire`, `aa-hextrade`).
