# AlphaArena technical report

What AlphaArena is made of, how fast it trains on its development machine, where the time goes, what
learning looks like, and which parts came from AlphaDefect. Numbers are from December 2026 on the
machine described in [Hardware](#hardware).

- [Architecture](#architecture)
- [Hardware](#hardware) and [training throughput](#training-throughput)
- [CPU and GPU utilization and bottlenecks](#cpu-and-gpu-utilization-and-bottlenecks)
- [Learning curves](#learning-curves)
- [What came from AlphaDefect](#what-came-from-alphadefect)

## Architecture

AlphaArena trains one policy/value network per game by self-play PPO. The game is a black box behind a
schema: it lists the entity types (pieces, cards, tiles) with their fields and the action types with
their slots, and every decision point arrives as a frame of entities and legal actions. Nothing in the
trainer knows which game it is playing. See [architecture.md](architecture.md) for the code layout and
[protocol.md](protocol.md) for the simulator contract.

```mermaid
flowchart LR
    subgraph games["Games"]
        rust["Rust libraries (C ABI)<br/>tic-tac-toe, Connect Four, chess,<br/>solitaire, deckbuilder, hextrade"]
        py["Python adapters over a pipe<br/>OpenSpiel: Kuhn, Leduc, blackjack,<br/>checkers, Othello; catanatron"]
    end
    subgraph cli["alphaarena (Mojo 1.2, one native binary)"]
        sim["Sim<br/>reset, frame, step,<br/>snapshot, restore"]
        actors["Actor processes<br/>whole self-play games,<br/>opponent pool, curriculum<br/>CPU threads or GPU"]
        learner["Learner<br/>PPO + GAE, Adam, EMA<br/>CPU threads or GPU"]
        ckpt[("Checkpoints and<br/>snapshot pool")]
        bg["Background evaluator<br/>(low priority)"]
    end
    subgraph tools["Evaluation and experiments"]
        eval["eval, compare (SPRT),<br/>league (Elo), panels"]
        oracle["Oracles: exact solvers,<br/>poker exploitability"]
        drivers["Optimizer, transfer suite,<br/>recipe explorer (Python stdlib)"]
    end
    rust --> sim
    py --> sim
    sim -- "binary frames" --> actors
    actors -- "decisions with behaviour<br/>log-probs and values" --> learner
    learner -- "new version" --> ckpt
    ckpt -- "weights" --> actors
    ckpt --> bg
    ckpt --> eval
    ckpt --> oracle
    drivers -. "runs the CLI" .-> cli
```

The network is built from the schema when training starts:

```mermaid
flowchart TB
    frame["Frame: entities by type (fields, references to other entities),<br/>legal actions (type, slots, fields), acting seat"]
    embed["Embed each entity: type tag, name and category embeddings,<br/>numeric fields through a projection; reference fields pass messages"]
    enc["Transformer encoder over all entity tokens plus a learned step token<br/>(d_model 32-128, 1-4 layers, multi-head attention and MLP)"]
    pool["Mean-pooled state vector"]
    act["Each legal action: its embedding (type, fields,<br/>tokens of the entities its slots point at)"]
    policy["Policy head: MLP over [action, state] gives one logit per legal action"]
    priv["Privileged inputs: hidden information<br/>(opponents' cards), seen by the value only"]
    value["Value head: MLP over [state, privileged] gives the acting seat's value"]
    frame --> embed --> enc --> pool
    frame --> act --> policy
    pool --> policy
    pool --> value
    priv --> value
```

One network plays every seat: frames are encoded from the acting seat's point of view, and hidden
information reaches only the value head, so the policy never sees what the player could not.

On the CPU, each learner thread runs whole frames through this network. With `train.device=gpu`,
the learner packs every frame of a minibatch into one matrix and runs the encoder, the reference
projections and the policy head on the GPU; the input embeddings, the value head and the optimizer
step stay on the CPU ([gpu-training.md](results/gpu-training.md)).

## Hardware

| Part | Specification |
|---|---|
| CPU | AMD Ryzen 7 9800X3D: 8 cores, 16 threads, up to 5.27 GHz, 96 MB L3 (3D V-Cache) |
| Memory | 32 GB (30.4 GiB usable) |
| GPU | AMD Radeon RX 9070 XT: 16 GB, RDNA 4 (gfx1201). It also drives the desktop. |
| OS | Fedora 44, Linux 7.3 |
| Toolchain | Mojo 1.2.0, Rust 1.100, Python 3.12 (tools and adapters only) |

The project's requirements call for one consumer GPU, a 16-thread CPU and 30 GB of RAM. For
comparison, AlphaDefect trained on an RTX 4090 learner plus an RTX 3090 for collection and evaluation.

## Training throughput

Environment steps per second over whole updates (collection plus the PPO update), with each game's
default config and background evaluation off. Medians of three runs from the
[device sweep](results/gpu-training.md). "CPU" is 16 threads for the learner and the actors; the GPU
column is the faster of the two GPU setups (learner only, or learner and actors).

| Game | Tokens per frame | Network (width × layers) | CPU steps/s | GPU steps/s | Best device | Speedup at 2 epochs | Speedup at 4 epochs |
|---|---|---|---|---|---|---|---|
| Hextrade | 167 | 128 × 3 | 617 | 1,839 | GPU learner and actors | 2.98x | 3.17x |
| Catanatron | 160 | 128 × 3 | 683 | 1,733 | GPU learner and actors | 2.54x | 2.95x |
| Othello | 65 | 128 × 3 | 3,119 | 5,298 | GPU learner and actors | 1.70x | 1.73x |
| Solitaire | 66 | 128 × 3 | 1,733 | 2,222 | GPU learner and actors | 1.28x | 1.46x |
| Checkers | 33 | 128 × 3 | 5,775 | 8,177 | GPU learner | 1.42x | 1.50x |
| Chess | 19 | 128 × 4 | 5,588 | 7,941 | GPU learner | 1.42x | 1.47x |
| Connect Four | 43 | 96 × 3 | 7,325 | 8,799 | GPU learner | 1.20x | 1.23x |
| Deckbuilder | 15 | 128 × 3 | 8,404 | 7,979 | CPU | 0.95x | 1.00x |
| Leduc poker | 4 | 64 × 2 | 25,345 | 23,142 | CPU | 0.91x | 0.84x |
| Tic-tac-toe | 10 | 48 × 2 | 42,900 | 33,521 | CPU | 0.78x | 0.70x |
| Blackjack | 3 | 32 × 1 | 32,662 | 24,951 | CPU | 0.76x | 0.68x |
| Kuhn poker | 3 | 32 × 1 | 40,370 | 29,596 | CPU | 0.73x | 0.65x |

![GPU speedup per game](images/gpu-speedup.svg)

The GPU pays off when there is enough work per frame to fill it: about 20 tokens or more for the
learner, about 60 for the actors as well. Below that, kernel launches and transfers cost more than
16 CPU threads take to do the work. Four epochs double the learner's work per update and so widen
the gap. The default device setting, `auto`, still means the CPU: GPU results differ from CPU
results in float32 rounding, so a default that picked the GPU would make the same config and seed
train differently on machines with and without one. [config.md](config.md) and
[gpu-training.md](results/gpu-training.md) say which games to switch.

How training got this fast:

| Change | Effect |
|---|---|
| Rewritten in Mojo (#26) | One native binary; no Python or PyTorch in the training loop |
| Parallel learner, batched network (#29) | Connect Four's PPO step 111 s → 2.5 s per update (44x); forward and backward per frame 5.55 → 0.68 ms on Connect Four and 78.5 → 5.61 ms on hextrade |
| Chess as a Rust game (#33) | The chess simulator went from about 4,600 to 287,000 steps per second on one core |
| GPU learner and actors (#36) | 1.2x to 3.2x on the games with 19 tokens per frame or more |

## CPU and GPU utilization and bottlenecks

### Where an update's time goes

![Where an update's time goes on the CPU](images/time-split.svg)

Measured with the `actor_timing` and `ppo_timing` records that training writes to `metrics.jsonl`,
on the CPU with each game's default config. The full tables, including four epochs, are in
[training-time-profile.md](results/training-time-profile.md).

- **The network is the cost.** For the eight games with a network width of 96 or more, the
  learner's forward and backward passes take 74–87% of an update, and the actors' forward passes
  another 10–15%. The backward pass costs about 1.8 times the forward pass. At four epochs the
  learner's share rises to 83–93%.
- **The games are cheap.** The game engine takes under 2% of an update for Connect Four,
  deckbuilder, Solitaire and Hextrade, 7% for chess (its reference seats run Stockfish) and 4–10%
  for the board games that run as Python processes behind a pipe (checkers, Othello, Catanatron).
- **Except for the three small card games.** Kuhn poker, Leduc poker and blackjack spend 44–68% of
  an update in OpenSpiel, but a whole update takes 0.1–0.2 s. Running several seeds side by side
  uses the machine better than any device setting.
- **Updates train on more decisions than they ask for.** An update collects whole games, so
  Solitaire trains on about 61,000 decisions per update and Catanatron on about 128,000, where the
  config asks for 16,384.

### How the CPU scales

The learner splits each minibatch over threads that each run whole frames, and the actors advance
all their games one decision per round on several threads.

- Eight learner threads run 6.7–7.0 times as fast as one on Connect Four, Othello, chess and
  Solitaire, and 4.9 times on Hextrade.
- Sixteen threads (both hyperthreads of every core) give 4.0–8.7 times, and are slower than eight
  on chess, Solitaire and Hextrade: the larger games are limited by memory traffic, not
  arithmetic. On a single thread Hextrade takes 3.8 ms per sample; with sixteen threads each
  sample's thread time grows about four times.
- `train.learner_threads=8` is 9–14% faster per update than sixteen threads on chess, Othello,
  Solitaire and Hextrade, and 11% slower on Connect Four.

### Measured CPU and GPU use

![CPU and GPU use while training Hextrade](images/utilization.svg)

[`utilization.py`](../benchmarks/technical_report/utilization.py) samples how busy all 16 CPU
threads and the GPU are while `alphaarena train` runs (every 0.25 s; 0.1 s for Connect Four).
Means over each phase of the second update, one run per setup:

| Game | Setup | Steps/s | Collecting: time, CPU, GPU | Updating: time, CPU, GPU |
|---|---|---|---|---|
| Hextrade | CPU only | 628 | 19.9 s, 83%, 0% | 118.6 s, 99%, 0% |
| Hextrade | Learner on the GPU | 1,684 | 19.8 s, 83%, 0% | 31.8 s, 40%, 51% |
| Hextrade | Learner and actors on the GPU | 2,066 | 10.2 s, 47%, 92% | 31.9 s, 40%, 50% |
| Connect Four | CPU only | 7,674 | 0.28 s, 87%, 0% | 1.34 s, 88%, 0% |
| Connect Four | Learner on the GPU | 9,357 | 0.28 s, 75%, 9% | 1.05 s, 46%, 33% |
| Connect Four | Learner and actors on the GPU | 9,045 | 0.32 s, 54%, 99% | 1.05 s, 44%, 37% |

These are single runs on an idle machine. They came out 2–12% faster than the device sweep's
medians in the [throughput table](#training-throughput), which keeps the sweep's numbers.

- **On the CPU alone, the processor is saturated.** Training keeps 83–99% of all 16 threads busy in
  both phases, and the card idles.
- **During a GPU update, neither device is saturated.** Hextrade's update drops from 119 to 32
  seconds, but the GPU is busy only about half of that time and the CPU at 40%, about six threads.
  For each device batch the learner builds the frames' input embeddings on the CPU, runs the
  encoder and policy head on the GPU, computes the value head and the loss on the CPU, then runs
  the backward pass the same way in reverse, so each side waits for the other.
- **GPU actors fill the card while collecting.** They keep it 92–99% busy and halve Hextrade's
  collection time, with the CPU half idle. On Connect Four the same setup collects more slowly than
  CPU actors, because its frames are too small to fill the card.
- **Collecting and updating take turns**, which shows as alternating blocks in the chart. On the
  CPU this costs little, since both phases keep most threads busy. With a GPU it leaves one device
  waiting: the card during CPU collection, and most of the CPU during the update.

### What limits training now

1. **The learner's CPU part, and the hand-offs around it.** On the GPU, Hextrade's learner takes
   308 µs per sample against 1,010 µs on 16 CPU threads. Of the 308 µs, 140 µs is still CPU work:
   building each frame's input embeddings and running the value head. Because the CPU and GPU parts
   run one after the other, the card is busy only half of the update. Moving that work to the GPU,
   or preparing the next device batch on the CPU while the GPU runs the current one, is the largest
   remaining gain for the large games.
2. **Collection and learning take turns.** The actors wait for new weights while the learner
   updates, and the learner waits for the next batch. Collecting the next batch during the update,
   one version stale, would keep both devices busy. The learner already corrects for slightly stale
   data (PPO ratios against the behaviour policy, and a staleness limit), so this is a change to the
   training loop rather than to the algorithm.
3. **Waiting for the GPU spins a CPU core.** The Mojo runtime busy-waits in `synchronize`, so a GPU
   learner keeps one core at 100% even while the card does the work.
4. **Small frames on the GPU.** A round trip to the GPU costs about 20 µs. Games with fewer than
   about 20 tokens per frame cannot amortize that, which is why tic-tac-toe, the poker games,
   blackjack and deckbuilder train as fast or faster on the CPU.
5. **One memory pool per GPU process.** Each GPU process reserves its own pool: by default 2 GiB
   for the learner and 512 MiB per actor, plus about 200 MiB the runtime takes. Hextrade with the
   learner and four actors on the GPU used about 5 GiB of the card's 16 GB, which also drives the
   desktop. That limits how many GPU runs fit at once.

## Learning curves

The curves below come from runs of the [recipe exploration](results/value-normalization.md): each
game's own config with no hints and no privileged critic inputs, so the network learns from the
rules and the result alone. Every saved checkpoint (every tenth version) was measured afterwards
against an exact reference, so the curves show playing strength rather than training reward.
Three runs shared the machine at a time, so the x axis is environment steps, not minutes.

### Tic-tac-toe and Connect Four: oracle move accuracy

![Oracle move accuracy during training](images/learning-curves.svg)

Accuracy is the share of held-out positions where the network's move keeps the solved result: a
won position stays won, a drawn one stays drawn ([oracles.md](oracles.md)). Random play and the
reference bot, measured on the same positions, are the dashed lines. Three recipes, three seeds
each:

- **Tic-tac-toe, default recipe.** Accuracy climbs from the random-play level to a best of 82–84%
  on each seed, then falls back: the final checkpoints score 70–73%. Four epochs reach 92% at 1M
  steps (89–93% across seeds) without falling back; with value normalization added, 88% (80–95%).
- **Connect Four.** By the first saved checkpoint, 115K steps in, every run is at 73–79%, well
  above random play's 67%. After that the default recipe stays flat at about 75% for the remaining
  900K steps, and four epochs reach 77%. Four epochs with value normalization climb steadily to 83%
  (82–85% across seeds) and are the only recipe still improving at 1M steps. On decisive
  positions, where one wrong move gives the result away, they score 67% against the default's 51%.
- None of these recipes is the default yet. [value-normalization.md](results/value-normalization.md)
  has the full results; the recipes have not yet been tried on the held-out games.

### Kuhn poker: exploitability

![Kuhn poker exploitability during training](images/kuhn-curve.svg)

Exploitability is what a best response wins per game against the network, so lower is better and
0 is a Nash equilibrium; random play gives up 0.46 chips per game. Kuhn poker's equilibrium mixes
its actions (it bluffs with the worst card some of the time), which a player that always picks its
most likely action cannot do:

- Sampled from the policy, the way it trains, the network falls from 0.20 to 0.07 chips per game
  within 1M steps. This is an upper estimate from 1,000 samples per information set.
- Played greedily, the way `alphaarena eval` plays by default, it stays at 0.17 from 400K steps on.
- The three recipes end at the same values (greedy 0.167 on every seed, sampled 0.063–0.072), so
  for Kuhn poker the choice of recipe does not matter at this budget.

### Solitaire: games won

![Solitaire: share of training games won](images/solitaire-curve.svg)

One run of the default recipe for 2M steps (32 minutes on half the machine). The share of training
games won climbs from 1.5% to between 25% and 32%, against 34% for the reference bot on the same mix
of draw 1 and draw 3. On 480 validation deals the final checkpoint wins 25.8% with sampled moves,
which matches the curve, but only 7.5% when it always plays its most likely move: greedy games end
with fewer cards revealed (8 against 12) and fewer on the foundations (10 against 19), after more
passes through the stock. Greedy evaluation understates this network by more than three times. The
same holds at draw 1 (11.7% greedy, 42.5% sampled) and draw 3 (3.3% and 9.2%).

## What came from AlphaDefect

[AlphaDefect](https://github.com/hmty-CHEN/AlphaDefect-Public) ([paper](https://arxiv.org/abs/2611.31076),
MIT, by Qiyue Chen) reached expert play in Slay the Spire 2 with one PPO-trained network per
character, written in Python and PyTorch. AlphaArena started on 5 December 2026 from a copy of chosen
AlphaDefect files at commit `51b6ccb` (commit `b90ad2b`), generalized their ideas from one game to any
game described by a schema, then rewrote everything in Mojo (#26). The reference copies were removed
later (#33); [NOTICE.md](../NOTICE.md) lists the sources.

### Inherited: adapted from AlphaDefect code

Nine files in the Mojo engine start with an "Adapted from AlphaDefect" header. Counted whole,
including everything AlphaArena later added to them, they are 5,337 of the engine's 24,715 lines
(22%). No AlphaDefect code runs as is: it was Python, and every adapted part was rewritten in Mojo
and generalized from Slay the Spire 2 to any schema.

| AlphaArena file | From AlphaDefect | What was inherited | What AlphaArena added in the same file |
|---|---|---|---|
| `model/__init__.mojo` | `model.py` | Transformer over entity tokens, scoring each candidate action, privileged inputs for the value only | Network built from any schema (entity, action and reference fields), learned step token, batched matrix forward and backward with SIMD kernels, GPU path, value normalization |
| `model/checkpoint.mojo` | `model.py` | Loading weights into a network whose inputs changed, zeros for new vocabulary | Generalized to every named input; AlphaArena's own `.aa` format |
| `train/learner.mojo` | `train.py` | PPO details: clipped ratios against the behaviour policy, staleness limit, EMA of the weights, skipping non-finite steps with Adam | Deterministic multi-threaded update, entropy schedule, value normalization, early stop on KL, batched GPU learner, timers |
| `train/rollout.mojo` | `train.py` | GAE with bootstrapping at cut segments | One trajectory per seat for multiplayer games, reward shaping |
| `train/actor.mojo` | `actor.py` | Actor processes with versioned weights, whole games discarded on an engine error | Self-play seats and opponent pool, many games per actor advanced together on several threads, batched GPU inference, timers |
| `train/bridge.mojo` | `bridge.py` | Remote actors over TCP: authenticated, JSON plus raw arrays, never pickle | Binary batch format shared with local actors |
| `eval/background.mojo` | `evaluator.py` | A separate low-priority process that scores new weights | |
| `frames.mojo` | `protocol.py` | Binary frame layout and decoding | Generic entity and action layout for any schema |
| `eval/sprt.mojo` | `tools/sprt.py` | Paired sequential probability ratio test | Generalized from wins to scores |

Twelve more AlphaDefect files informed the design without contributing code: what to evaluate,
report and log (features, config, evaluation, greedy play, inference, replays, value probes, the
environment and its client, evaluation seeds, deviation reports and text replays).

### Developed for AlphaArena

Everything else, at least 78% of the engine and all of the games and tooling:

| Area | What | Size |
|---|---|---|
| Game interface | Schema and simulator protocol for any turn-based game with 1-4 seats and hidden information; C ABI, pipe and socket transports; the `aa-sim` Rust crate for writing games | `docs/protocol.md`, `crates/` |
| Engine | The Mojo runtime with no Python or PyTorch: reverse-mode autodiff tape, blocked SIMD kernels, parallel deterministic learner, actor threads, batched GPU kernels | 19,378 of 24,715 Mojo lines |
| Self-play | Multiplayer seats, opponent pool with snapshots and frozen checkpoints, curricula | `train/pool.mojo`, `curriculum.mojo` |
| Games | Deckbuilder, Klondike solitaire, Hextrade (an original 3-4 seat trading game), chess, tic-tac-toe and Connect Four with exact solvers, OpenSpiel and catanatron adapters | 19,486 Rust lines, 4,007 Python lines |
| Evaluation | Fixed-seed evaluation with held-out test seeds, paired comparisons, Elo leagues, opponent panels, oracle move grading, poker exploitability, league history dashboard, transfer protocol with held-out games | `eval/`, `benchmarks/` |
| Search and imitation | Sampled-world rollout, beam and MCTS players, lookahead hints, teachers, behaviour cloning, hybrid PPO | `plan/`, `hints/`, `teacher/` |
| Experiments | Improvement loop (plateau detection, mistake reports, hint trials), budgeted experiment driver, recipe explorer | `loop/`, `optimizer/`, 17,108 Python lines in `optimizer/` and `benchmarks/` |

### Not carried over

Slay the Spire 2 itself, AlphaDefect's game engine and its game-specific hints are not part of
AlphaArena. AlphaArena's hints are generic lookahead computed from any game's snapshot and restore.
