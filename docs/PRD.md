# AlphaArena: product requirements

AlphaArena trains reinforcement-learning agents for turn-based games, single-player or multiplayer, against any simulator that speaks its protocol. The simulator describes its game once, in a schema. The framework builds the network from that schema, trains with PPO, evaluates on fixed seeds, and helps a person or an agent find what the model is missing.

It grows out of [AlphaDefect](https://github.com/hmty-CHEN/AlphaDefect-Public) (MIT), which reached expert play in Slay the Spire 2 with one network per character. AlphaDefect is built around one game. AlphaArena keeps its design and its hard-won training details, and moves everything game-specific behind a schema.

## 1. Goals

1. **Plug in a new game without writing Python.** A simulator that emits the schema and frames trains with a config file and one command.
2. **Train well, not just train.** Match AlphaDefect's results when given the same inputs (see the Slay the Spire 2 benchmark in section 8).
3. **Fast enough for long runs.** Simulators run in-process and are stepped in batches, writing straight into the trainer's arrays.
4. **Make the improvement loop a tool.** Detect plateaus, list likely mistakes, test proposed hints against a baseline, and keep only the hints that win.
5. **Survive game changes.** New cards, items or hint fields load into an existing checkpoint without retraining from scratch.
6. **Multiplayer through self-play.** In a turn-based game for several players, one network plays every seat and improves against itself and its past versions.

## 2. Non-goals

- Games with simultaneous moves or real-time play. Every decision point belongs to exactly one player. (Turn-based multiplayer is in scope: section 5.7.)
- Separately trained agents per seat, or teams. In multiplayer games one shared network plays all seats.
- Learning from pixels.
- Search at the same depth as AlphaDefect's tree search over information sets. Lookahead hints and a simple search at play time are in scope; a full tree search is later work.
- Writing hints automatically without review. Agents propose hints; a statistical test decides whether they stay.
- A hosted service or a GUI. AlphaArena is a library and a command-line tool.

## 3. Users

- **A game developer** who wants a strong bot to test balance, find dominant strategies and play against.
- **A researcher** who wants to compare training methods across games under one framework.
- **An agent** that runs the improvement loop: reads mistake reports, proposes hints, launches comparisons.

## 4. Core concepts

| Concept | Meaning |
|---|---|
| **Simulator** | The game's rules engine, built as a library AlphaArena loads (or, as a fallback, a process it talks to). |
| **Schema** | Sent once when the simulator connects: entity types, their fields and types, name lists, action types and what each action points at, capabilities, protocol version and hash. |
| **Entity** | One thing in the game state: a card, a creature, the player, an item. It has a type, an optional ID from a name list, and numeric and categorical fields. |
| **Action** | One legal move. It has a type and slots that point at entities ("play card e3 on creature e7"). The model only ever scores legal actions. |
| **Frame** | One decision point, sent as binary arrays laid out by the schema: entities by type in columns, actions as index arrays. |
| **Capability** | An optional simulator feature declared in the schema, such as `snapshot_restore` or `deterministic_seed`. Features that need it turn on only when it is present. |
| **Seat** | One player's place in a multiplayer game. Each decision point says which seat acts (`to_play`). Single-player games have one seat. |
| **Perspective** | A multiplayer frame is encoded from the acting seat's point of view: what that seat cannot see is left out or marked privileged, and other seats are numbered relative to it. |
| **Hint** | A precomputed field that helps the model, such as "HP after this action and ending the turn". Either written in the simulator for one game, or computed by AlphaArena for any game through lookahead. |

## 5. Requirements

### 5.1 Simulator protocol

- **P1. Schema handshake.** At connect time the simulator returns the schema as JSON. AlphaArena validates it and computes its hash.
- **P2. Binary frames.** Each frame holds, for each entity type, an integer ID array and a float array of shape `[count, fields]`, and for actions an integer array of shape `[count, slots]` of entity indices, plus the action types. Frames are little-endian and length-prefixed, and readable with `np.frombuffer` without copying.
- **P3. In-process batched API.** The simulator is a shared library (C interface; PyO3 for Rust) exposing at least:
  - `schema() -> json`
  - `reset_many(env_ids, seeds)`
  - `step_many(env_ids, action_indices) -> (done, outcome)` per game
  - `encode_into(env_ids, buffers)`: writes frames into arrays the trainer allocated
  - with `snapshot_restore`: `snapshot(env_id) -> handle`, `restore(env_id, handle)`, `release(handle)`
- **P4. Out-of-process fallback.** The same calls over a Unix socket or pipes, batched across games (one message steps N games). Used for simulators that cannot be loaded in-process.
- **P5. JSON debug mode.** The same schema and calls with JSON frames, for tests, debugging and writing a new simulator.
- **P6. Outcome.** At the end of a game the simulator reports a result: win or loss (a score per seat, P8), and optional named scalars (such as depth reached) that rewards can use.
- **P7. Errors.** A simulator error ends that game and AlphaArena discards the whole game from training rather than feeding PPO a forged result (AlphaDefect commits `b1a729f`, `51b6ccb`). Errors are counted and reported.
- **P8. Multiplayer.** The schema declares how many seats a game has. Each frame says which seat acts and is encoded from that seat's perspective. At the end of a game the simulator reports a score per seat (1 for a win, 0 for a loss, shared for a tie) and the outcome scalars per seat.

### 5.2 Config

- **C1.** One config file per game: how to load the simulator, the reward (terminal result plus optional shaping terms from outcome scalars or entity fields), which hints are on, and training settings.
- **C2.** Everything about the network's inputs comes from the schema. The config only overrides defaults (embedding sizes, which fields to normalize and how).

### 5.3 Model

- **M1.** Each entity becomes a vector from its name embedding, field values and type. Entities attend to each other (a transformer encoder over variable-length lists, batched without padding to the longest game in the batch, as in AlphaDefect's `features.py`).
- **M2.** Each legal action is scored from its type and the vectors of the entities it points at. A value head estimates the outcome from the pooled state.
- **M3. Fields matched by name.** Checkpoints store each input field's name. When the schema gains a field, card or item, its weights start at zero, so a loaded checkpoint gives the same outputs and training learns to use the new input. Removed fields are dropped and reported.
- **M4. Schema check.** Loading a checkpoint against a schema that differs in more than added or removed names (such as a field whose type changed) fails loudly.

### 5.4 Training

- **T1.** PPO with GAE, adapted from AlphaDefect's learner, including its stability details: clipped ratios against the policy that collected the data, a limit on how stale that policy may be, and an exponential moving average of the weights for evaluation.
- **T2.** Actor processes step many games each and run them through the model in one batch on the GPU.
- **T3.** One learner, several actors, and optional actors on a second machine (AlphaDefect's `bridge.py` design).
- **T4.** Checkpoints at a fixed interval and on stop, resumable.
- **T5. Settings sweep.** One command runs short trainings over a grid or random sample of settings (learning rate, discount, entropy, steps per batch, reward shaping weights), ranks them by evaluation score, and writes the winning config for the long run.

### 5.5 Evaluation

- **E1.** Greedy play on fixed seed lists, kept separate from training seeds (for example, train from seed 100,000 up and test from 0).
- **E2.** Paired comparison between two checkpoints or configs on the same seeds, with a sequential probability ratio test (adapted from AlphaDefect's `tools/sprt.py`) that stops as soon as the difference is clear.
- **E3.** Per-seed results written to CSV, so external baselines can be compared seed by seed.
- **E4.** A background evaluator that scores new checkpoints during training using idle resources.

### 5.6 Hints

- **H1. Game-specific hints** are ordinary schema fields the simulator fills. Each field may carry a `hint_group` tag so groups can be switched off for comparisons.
- **H2. Generic lookahead hints** for simulators with `snapshot_restore`. For each legal action: snapshot, take the action, play a default continuation declared in the config (such as "end the turn"), read the change in chosen entity fields and whether the game ended, then restore. Results become action fields such as `delta_player_hp`, `entities_removed` and `game_over`. Each hint is switched on in the config, and its cost per step is reported.

### 5.7 Multiplayer self-play

- **S1. One network, every seat.** Each seat's decisions form that seat's trajectory; the other seats' moves are part of its environment. Rewards come from the seat's own score and scalars.
- **S2. Opponent pool.** Training games mix the current policy with past snapshots (kept at a set interval) and the simulator's reference bot, in proportions set in the config, so the policy does not overfit to itself or forget how to beat older play. Only seats played by the current policy produce training data.
- **S3. Evaluation against fixed opponents.** Greedy play against a fixed opponent set (reference bots, a named checkpoint) on fixed seeds, rotating the evaluated player through the seats. The paired comparison (E2) compares two players against the same opponents on the same seeds and seats.
- **S4. Ratings.** A league of checkpoints and reference bots plays round-robin games, and each gets a rating (Elo or similar) with an uncertainty, so progress shows even when win rates against a fixed set saturate.

### 5.8 Improvement loop

- **L1. Plateau detection.** Flag when the evaluation score has not improved by more than a set margin over a set number of updates.
- **L2. Mistake report.** For a checkpoint, list the decisions most likely to be errors, ranked:
  - the value estimate falls sharply right after the model's own choice
  - a short lookahead prefers a different action (needs `snapshot_restore`)
  - games the model rated as likely wins, then lost
  - choices where a reference bot supplied by the simulator does better
- **L3. Readable replays.** Each item in the report shows the state, the model's probability and value for each legal action, the action taken and what followed, as text and as JSON.
- **L4. Hint trial.** One command takes a proposed hint (a new schema version or a lookahead hint switched on), branches training from the current checkpoint with and without it, and compares the two with E2. The result and the decision are written to a log.
- **L5. Agent use.** The report and trial commands work without a person present, so an agent can run the loop, propose hints and launch trials. Keeping a hint in the default config still needs approval.

## 6. Non-functional requirements

- **Throughput.** Measure steps per second for the example game in-process before setting targets. The framework, not the simulator, must not be the bottleneck: with a trivial simulator, AlphaArena's overhead per step should be small next to model inference.
- **Determinism.** With `deterministic_seed`, the same seed and actions give the same game. A check command verifies this for any simulator.
- **Reproducibility.** Every run records the config, schema hash, code commit and seeds.
- **Portability.** Linux first. Python 3.12, PyTorch, NumPy. The first machine has an AMD Radeon RX 9070 XT (16 GB, RDNA4), so training must run on PyTorch's ROCm build as well as CUDA. CUDA-only code in the parts copied from AlphaDefect (TF32 switches, CUDA streams, `torch.compile` over packed attention) must either work on ROCm or fall back cleanly.
- **Attribution.** Code adapted from AlphaDefect keeps its MIT notice. `NOTICE.md` lists the source files and commit `51b6ccb`.

## 7. Milestones

Three stages, each on a harder simulator:

1. **The example games** (M2–M6), all in this repo, written in Rust and run in-process, so framework bugs show up quickly and are not confused with encoder bugs. They are also the templates for writing a new simulator:
   - a small **deckbuilder** with original cards and enemies, the closest stepping stone to Slay the Spire 2;
   - **Klondike solitaire**, a widely known single-player card game with hidden cards and long games;
   - an original **hex trading game** for three or four players (dice-driven resource production on a hex board, building, trading between players), the test for multiplayer self-play.
2. **Slay the Spire 2** (M7–M9): the first real test, using AlphaDefect's headless engine, with AlphaDefect's per-seed results as the baseline.
3. **Other games** plug in the same way once the protocol is stable.

| # | Milestone | Done when | Estimate |
|---|---|---|---|
| M0 | Seed the repo | New repo; first commit adds the chosen AlphaDefect files unchanged with `NOTICE.md` | 0.5 day |
| M1 | Protocol and schema spec | `docs/protocol.md` defines P1–P7 with a worked example; reviewed | 1–2 days |
| M2 | Example games | A shared Rust crate for writing simulators (frame encoding, PyO3 class, C interface, socket server). Three games built on it and loaded in-process through PyO3, each implementing P1–P8 with `snapshot_restore`, `deterministic_seed` and a scripted reference bot, with JSON mode matching binary mode on 1,000 seeds: the deckbuilder (cards, enemies with shown intents, a short run of fights with card rewards; original content), Klondike solitaire (draw 1 and draw 3), and the hex trading game (three or four seats, trading between players, every frame from the acting seat's perspective) | 5–8 days |
| M3 | Training end to end | `uv sync` installs ROCm PyTorch and a check confirms the RX 9070 XT is used; model (M1–M4), actors and learner (T1–T4) and self-play (S1, S2) train on all three example games; win rate rises clearly above a random player within an hour on that GPU (for the hex game: against reference bots) | 5–8 days |
| M4 | Evaluation and sweep | E1–E4, S3, S4 and T5; settings sweep on the deckbuilder; a rating league on the hex game | 3–4 days |
| M5 | Lookahead hints | H2 on the example game; trial against the M4 baseline | 2–3 days |
| M6 | Improvement loop | L1–L5; one full pass on the example game: report, proposed hint, trial, decision | 3–5 days |
| M7 | Slay the Spire 2 simulator | C# encoder in AlphaDefect's `Sts2Headless` emitting the schema, with no game-specific hints; AlphaDefect's hints added as fields tagged by `hint_group`, grouped by observation format; batched out-of-process bridge (P4); determinism check passes | 4–7 days |
| M8 | Slay the Spire 2 training | Settings sweep and a first long run for the Ironclad, with the character and ascension as inputs to one agent per game; the improvement loop run at least once | 1–2 weeks of work, plus training time |
| M9 | Ironclad benchmark | Runs as in section 8 | weeks of training |

M0–M6 is about 3–5 weeks of work. M7–M9 come after M6.

## 8. Success metrics

**Example games (M3–M6).**

- Deckbuilder and solitaire: the trained agent beats the scripted reference bot and a random player on held-out seeds, with E2 confirming the difference.
- Hex trading game: the trained agent, playing one seat against reference bots in the others, wins clearly more than its share (more than 1/3 at three seats), confirmed by E2; its rating rises over training (S4).
- At least one hint trial completes the loop end to end, kept or rejected by the test.

**Slay the Spire 2 benchmark (M8–M9).** The Ironclad at Ascension 10 on game v0.113.1, on AlphaDefect's R1 seed list (`seeds/R1.json`, 1,000 runs), compared seed by seed with `results/table3/table3_ironclad_r1_greedy.csv` (AlphaDefect: 67.9% greedy). If v0.113.1 is no longer available, the benchmark moves to v0.114.0 with AlphaDefect's `game-v0.114.0/` engine, and AlphaDefect's network is run there as the baseline (no released network was trained on v0.114.0).

1. **With AlphaDefect's hints:** does AlphaArena reach a comparable greedy win rate? AlphaDefect trained on far more compute (two 24 GB GPUs for weeks), so results are reported against GPU-hours. AlphaDefect's released training logs (`data/training/`) cover only the Defect, the Regent and the Silent, so they give a rough learning curve to compare against, not one for the Ironclad. This tests the framework.
2. **With only generic lookahead hints:** what share of the gap between no hints and AlphaDefect's hints does it close? This tests the generic hint approach.
3. **Optional:** the same with hint groups added in the order of AlphaDefect's formats, to measure what each group bought.

## 9. Dependencies

- For M7–M9: your own copy of Slay the Spire 2 on the matching public-beta branch (v0.113.1, or v0.114.0 as a fallback), the .NET 9 SDK, and AlphaDefect's engine at commit `51b6ccb`. AlphaDefect ships no game files.
- Hardware: one AMD Radeon RX 9070 XT (16 GB), a 16-thread CPU and 30 GB of RAM, for every milestone. AlphaDefect used an RTX 4090 learner and an RTX 3090 for collection and evaluation, for weeks per character, with 24 GB on each card. The benchmark compares at the compute actually used (section 8), and rented GPUs can be added for M9 if the comparison needs them.
- Python 3.12 and dependencies managed by uv, with a `uv.lock` in the repo. PyTorch comes from PyTorch's ROCm wheel index (`https://download.pytorch.org/whl/rocm7.1`), pinned through `[[tool.uv.index]]` with `explicit = true` and `[tool.uv.sources]`. `torch==2.10.0+rocm7.1` already runs on this card (gfx1201) on this machine; the ROCm runtime ships in the wheel, so no system ROCm install is needed. A CUDA index can be added as a second source for Nvidia machines.

## 10. Risks

| Risk | Mitigation |
|---|---|
| The schema cannot express some game's state or actions cleanly | Design it against the example game and Slay the Spire 2 before freezing it; it has a version number so later changes are possible |
| The example games are too easy to expose problems that matter on real games | Give the deckbuilder hidden information, randomness, multi-turn planning and run-level choices; solitaire adds long games and hidden cards; the hex game adds opponents; move to Slay the Spire 2 as soon as M6 is done |
| Self-play cycles or collapses (the policy beats its last version but forgets how to beat older ones) | Opponent pool of past snapshots and reference bots (S2); ratings over a league (S4); evaluation against fixed opponents (S3) |
| Trading between players adds long negotiation sequences and huge action spaces | Trades are a fixed menu of offers, each answered in turn; a cap on offers per turn |
| An example game copies a commercial game's content | Original names, rules and content; well-known traditional games (Klondike) only |
| Steam no longer offers the v0.113.1 beta branch | Fall back to v0.114.0 as in section 8; check availability before M7 |
| Generic lookahead hints are too slow per step | Each hint is optional with its cost reported; restrict them to chosen decision types |
| PPO is unstable on a new game | Settings sweep (T5); AlphaDefect's stability details carried over; plateau detection (L1) |
| Hints do not help, or make play worse (AlphaDefect decision record #262) | Every hint goes through a paired trial (L4); nothing joins the default config untested |
| Agent-proposed hints are plausible but wrong | Proposals are cheap and the trial decides; approval is needed to keep one |
| The Slay the Spire 2 comparison is unfair on compute | Report compute next to results; compare at matched budgets where possible |
| PyTorch on ROCm with RDNA4 lacks a feature or is slower than expected (packed attention, `torch.compile`, bf16) | Check the stack first in M3 with a small benchmark; keep a plain-PyTorch path for every optimized one |
| 16 GB of GPU memory and one GPU limit batch size and speed | Smaller model for the example game; gradient accumulation; collection on the CPU's 16 threads; rented GPUs for M9 if needed |
| The C# bridge is slower than in-process | Batched out-of-process calls (P4); measure before optimizing |

## 11. Decisions

1. The name is AlphaArena.
2. Slay the Spire 2 is owned. Whether Steam still offers the v0.113.1 beta branch is checked before M7; section 8 gives the fallback.
3. Hardware is one AMD Radeon RX 9070 XT (section 9).
4. The example game is written in Rust and loaded in-process through PyO3.
5. Rule-changing settings such as character or difficulty are inputs to one agent per game, not separate agents.
6. Turn-based multiplayer games are in scope, trained by full self-play with one shared network (2026-12-08).
7. The example games are the deckbuilder (original cards and enemies), Klondike solitaire, and an original hex trading game for three or four players (2026-12-08).
