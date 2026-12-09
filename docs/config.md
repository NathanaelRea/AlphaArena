# AlphaArena game config

One TOML file per game (PRD C1). It says how to load the simulator, the reward, which hints are on, and
the training, evaluation and improvement-loop settings. Everything about the network's inputs comes
from the simulator's schema; the config only overrides defaults (C2). The loader is
`src/alphaarena/config.py`; this page documents every key it accepts.

- Every section and key is optional and has a default, so a minimal config is just `[simulator]`.
- Unknown keys are an error (`ConfigError`), so typos do not pass silently. Keys under `[settings.*]`,
  `[simulator.options]`, `[model.fields]` and `[sweep.space]` are free-form.
- An integer is accepted where a float is expected (`lr = 1` means `1.0`). Other value types are not
  converted or checked when the file is loaded.
- Every command that takes a config also takes `--set KEY=VALUE` (repeatable) to override one key by its
  dotted name, for example `--set train.lr=1e-4 --set simulator.frames=json`. The value is read as JSON
  when it parses (numbers, `true`, lists, quoted strings) and as a plain string otherwise. In Python:
  `config.load(path, {"train.lr": 1e-4})` or `cfg.with_overrides({...})`.

## Minimal example

```toml
[simulator]
kind = "pyo3"
module = "aa_deckbuilder"
```

## Full example

Every section with its keys (values here are illustrative, not recommendations; defaults are listed
in the tables below).

```toml
[simulator]
kind = "pyo3"                    # pyo3 | capi | socket | pipe
module = "aa_deckbuilder"
frames = "binary"                # binary | json
connect_timeout = 30.0
[simulator.options]              # passed to the simulator as JSON
max_floors = 6

[settings.train]
character = ["ironclad", "silent"]   # a list: sampled uniformly per game
ascension = 10                       # a value: fixed
[settings.eval]
character = "ironclad"
ascension = 10

[seeds]
train_start = 100000
eval_start = 0
eval_count = 500
# eval_file = "seeds/R1.json"

[reward]
win = 1.0
loss = 0.0
[[reward.shaping]]
field = "player.hp"
weight = 0.01
kind = "delta"
[[reward.shaping]]
scalar = "floors"
weight = 0.02

[hints]
disable_groups = ["previews"]
[hints.lookahead]
enabled = true
policy = "action_types"
action_types = ["end_turn"]
max_steps = 1
fields = ["player.hp", "enemy.hp"]
entities_removed = ["enemy"]
game_over = true
only_when = ["play_card"]
max_actions = 32

[model]
d_model = 128
n_layers = 3
n_heads = 4
ff_mult = 2
name_dim = 0
cat_dim = 16
dropout = 0.0
head_hidden = 256
attention = "auto"
compile = false
bf16 = false
[model.fields."player.hp"]
norm = "scale"
scale = 80
[model.fields."card.upgraded"]
drop = true

[train]
device = "auto"
actor_device = "auto"
n_actors = 4
envs_per_actor = 64
lr = 3e-4
gamma = 0.997
gae_lambda = 0.95
clip = 0.2
entropy_coef = 0.01
value_coef = 0.5
max_grad_norm = 1.0
steps_per_update = 16384
epochs = 2
minibatch = 4096
max_staleness = 2
target_kl = 0.0
max_game_steps = 10000
ema_decay = 0.99
total_updates = 0
time_limit_minutes = 0.0
checkpoint_every = 25
seed = 0
[train.bridge]
enabled = false
bind = "0.0.0.0"
port = 47800
# token_file = "~/.alphaarena/bridge.token"

[selfplay]
current = 0.8
snapshot = 0.2
reference = 0.0
snapshot_every = 10
pool_size = 8

[eval]
greedy = true
use_ema = true
background = true
every = 10
games = 200
device = "cpu"
envs = 64
max_steps = 10000

[sprt]
delta = 0.03
alpha = 0.05
beta = 0.05
batch = 200
max_games = 2000

[sweep]
mode = "random"
trials = 8
updates = 30
time_limit_minutes = 0.0
eval_games = 300
[sweep.space]
"train.lr" = { log_uniform = [1e-4, 1e-3] }
"train.entropy_coef" = [0.003, 0.01, 0.03]
"train.gamma" = { uniform = [0.99, 0.999] }

[loop]
plateau_margin = 0.01
plateau_window = 50
report_games = 50
report_top = 20
value_drop = 0.25
confident_win = 0.7
trial_updates = 50
log = "hints/decisions.jsonl"
```

The configs in `configs/` are working examples: `configs/toy.toml` and `configs/toy_mp.toml` (the
pure-Python test games, single-player and for 2 to 4 players) and the three example games
`configs/deckbuilder.toml`, `configs/solitaire.toml` and `configs/hextrade.toml` (3 or 4 players).

## `[simulator]`: loading the simulator

How AlphaArena reaches the simulator (protocol `docs/protocol.md`, sections 5–7). `make_sim(cfg, n_envs)`
reads this section.

| Key | Type | Default | Meaning |
|---|---|---|---|
| `kind` | string | `"pyo3"` | `pyo3`: a Python module (section 5.1). `capi`: a shared library with the C interface (section 5.3). `socket`: a server on a Unix socket (section 6). `pipe`: a server process talking on its stdin/stdout (section 6). |
| `module` | string | — | `pyo3`: the module to import. It must have `Simulator(n_envs, options_json)`, and should have a module-level `schema()`. Any module with that interface works, compiled or pure Python (`alphaarena.sim.toy`). |
| `library` | string | — | `capi`: path to the `.so`, relative to the current directory; or a dotted Python module name (no `/`, not ending in `.so`) whose extension file is the library, e.g. `"aa_deckbuilder._native"`. |
| `socket` | string | — | `socket`: path of the Unix socket to connect to. If omitted and `command` is set, a temporary path is made and passed to the command as `{socket}`. |
| `command` | list of strings | — | `pipe`: the command to start; AlphaArena talks on its stdin/stdout. `socket`: an optional command to start first; AlphaArena then waits for the socket. A process AlphaArena started is stopped when the simulator is closed. |
| `options` | table | `{}` | Simulator-specific options, passed as JSON to `Simulator(n_envs, options)`, `aa_new` or the `NEW` message. |
| `frames` | string | `"binary"` | `binary`, or `json` for the JSON debug mode (P5): every frame is read through `encode_json`. Slower; needs the `json_frames` capability. |
| `connect_timeout` | float | `30.0` | `socket`: seconds to wait for the socket to accept connections. |

Placeholders replaced in each `command` argument: `{python}` (the running Python interpreter),
`{socket}` (the socket path), `{config}` (this config file's absolute path), `{config_dir}` (its
directory). Example: run a Python simulator out of process through `alphaarena serve`:

```toml
[simulator]
kind = "pipe"
module = "alphaarena.sim.toy"
command = ["{python}", "-m", "alphaarena", "serve", "{config}", "--set", "simulator.kind=pyo3", "--stdio"]
```

`alphaarena serve CONFIG (--socket PATH | --stdio)` loads the simulator the config describes and serves
it; the `--set simulator.kind=pyo3` above makes the served copy load the module in-process. The same over
a socket, with a server AlphaArena starts itself (`--once` makes it exit when the connection closes, even
if AlphaArena is killed):

```toml
[simulator]
kind = "socket"
module = "alphaarena.sim.toy"
command = ["{python}", "-m", "alphaarena", "serve", "{config}", "--set", "simulator.kind=pyo3",
           "--socket", "{socket}", "--once"]
```

## `[settings.train]`, `[settings.eval]`: rule-changing settings

Settings are the schema's `settings` (protocol section 2.5), such as character or difficulty, fixed at
reset. Keys are setting names from the schema; names and ranges are checked against it when games are
reset (an unknown name or an out-of-range value is an error). A setting left out takes the simulator's
default.

- A value fixes the setting: `ascension = 10`.
- A list is sampled uniformly for each game: `character = ["ironclad", "silent"]`
  (`alphaarena.sim.sample_settings`).

In multiplayer games the setting `players` is the number of seats (protocol sections 2.1 and 2.5), such as
`players = [3, 4]`. It is checked against the schema's `players` range; a game with a fixed seat count
accepts `players` equal to that count even if it does not declare the setting.

`[settings.train]` is used for training games (and by `alphaarena check` and `alphaarena bench`);
`[settings.eval]` for evaluation games. Only these two tables are read.

## `[seeds]`: which games train and which evaluate

Training and evaluation use disjoint seed ranges (PRD E1).

| Key | Type | Default | Meaning |
|---|---|---|---|
| `train_start` | int | `100000` | Training games use seeds `train_start`, `train_start + 1`, ... |
| `eval_start` | int | `0` | Held-out evaluation seeds are `eval_start .. eval_start + eval_count - 1`. |
| `eval_count` | int | `500` | Number of evaluation seeds. |
| `eval_file` | string | — | A JSON file holding a list of seeds; overrides `eval_start` and `eval_count`. |

## `[reward]`: reward

The terminal reward plus optional shaping terms (C1). At the end of a game each seat is rewarded for its
own score (protocol section 5.2): 1 for a win, 0 for a loss, a share for a tie, which gets the reward in
proportion between `loss` and `win` (`loss + (win - loss) * score`: two winners of four get halfway). A
single-player game has one seat.

| Key | Type | Default | Meaning |
|---|---|---|---|
| `win` | float | `1.0` | Reward at the end of a won game (score 1). |
| `loss` | float | `0.0` | Reward at the end of a lost game (score 0). Games that end in a simulator error (status -1) are discarded, not rewarded (P7). |
| `shaping` | array of tables | `[]` | Shaping terms, below. |

Each `[[reward.shaping]]` term has exactly one of `field` or `scalar`:

| Key | Type | Default | Meaning |
|---|---|---|---|
| `field` | string | — | `"type.field"`: an entity field, summed over the entities of that type in each frame. |
| `scalar` | string | — | An outcome scalar name (the schema's `outcome.scalars`), the seat's own value; applied at the end of the game only. |
| `weight` | float | `0.0` | Multiplier. |
| `kind` | string | `"delta"` | For `field` terms: `delta` (potential-based on the change between frames, consistent with `gamma`) or `value` (the value itself, every step). |

**Formulas.** The learner computes rewards from the frames it trains on (`alphaarena.train.rollout.RewardFn`),
so actors need no reward settings. Rewards are per **trajectory**: one seat's decisions in one game, in
order (in a single-player game, the whole game; in a multiplayer game the other seats' moves are part of
the seat's environment, PRD S1). For a trajectory with decision points s_0 .. s_{T-1} (the seat's own
frames, encoded from its perspective), the action a_t taken at s_t, and its end s_T (an empty frame: the
game is over), the reward of step t is

```
r_t = [t = T-1] * (loss + (win - loss) * score + sum over scalar terms  w * scalar)   terminal, the seat's own
    + sum over delta terms  w * (gamma * F(s_{t+1}) - F(s_t))                         potential-based shaping
    + sum over value terms  w * F(s_{t+1})                                             per-step value, after the action
```

where score and scalar are the seat's own (protocol section 5.2), F(s) is the term's field summed over the
entities of its type in frame s, and F(s_T) = 0 because the end state has no entities. A seat's last
decision may come well before the end of the game; its terminal reward goes on that decision. A `delta`
term telescopes: its discounted sum over a trajectory is -w * F(s_0) whatever the policy does, so it changes
credit assignment (the cost of losing HP shows up at once) but not which policy is best (Ng, Harada and
Russell, 1999). Note that F(s_T) = 0 also takes back the potential at the end of a won game; add a
`scalar` term (such as HP left) to reward finishing with more. `value` and `scalar` terms change the
objective. Advantages then use GAE(`train.gae_lambda`) with `train.gamma` (per decision of the seat) and
the behaviour policy's value estimates; the value after the last step is 0.

## `[hints]`: hints

| Key | Type | Default | Meaning |
|---|---|---|---|
| `disable_groups` | list of strings | `[]` | `hint_group` tags (H1) whose fields are removed from the model's inputs, to compare with and without them. |
| `lookahead` | table | | Generic lookahead hints, below. |

### `[hints.lookahead]`: generic lookahead hints (H2)

For simulators with `snapshot_restore`: for each legal action, snapshot, take the action, play a short
default continuation, read what changed, restore. Results become extra action fields named `la_*`.

| Key | Type | Default | Meaning |
|---|---|---|---|
| `enabled` | bool | `false` | Compute lookahead hints. |
| `policy` | string | `"action_types"` | The continuation after the candidate action: `action_types` (below), `reference` (the simulator's reference bot), or `first` (always the first legal action). |
| `action_types` | list of strings | `[]` | For `policy = "action_types"`: take the first legal action of these types, in this order of priority (such as `["end_turn"]`). |
| `max_steps` | int | `1` | Continuation steps after the candidate action. |
| `fields` | list of strings | `[]` | `"type.field"` entries whose change (summed over entities) becomes the action field `la_delta_<type>_<field>`. |
| `entities_removed` | list of strings | `[]` | Entity types whose drop in count becomes `la_removed_<type>`. |
| `game_over` | bool | `true` | Add `la_win` and `la_loss` (the game ended in a win or loss during the lookahead). |
| `only_when` | list of strings | `[]` | Compute only for frames that contain an action of one of these types (empty = every frame). |
| `max_actions` | int | `0` | Skip frames with more legal actions than this (0 = no limit). |

## `[model]`: the network

The model is built from the schema (M1, M2). These keys set its size and override per-field defaults.

| Key | Type | Default | Meaning |
|---|---|---|---|
| `d_model` | int | `128` | Width of entity and action vectors. |
| `n_layers` | int | `3` | Transformer encoder layers over the entities. |
| `n_heads` | int | `4` | Attention heads. |
| `ff_mult` | int | `2` | Feed-forward width as a multiple of `d_model`. |
| `name_dim` | int | `0` | Size of name (id) embeddings; `0` = `d_model`, otherwise names embed to `name_dim` and are projected up. |
| `cat_dim` | int | `16` | Embedding size for categorical fields. |
| `dropout` | float | `0.0` | Dropout rate. |
| `head_hidden` | int | `256` | Hidden width of the policy and value heads. |
| `attention` | string | `"auto"` | Attention implementation: `auto`, `grouped`, `padded` (plain-PyTorch fallback) or `nested`. |
| `compile` | bool | `false` | Use `torch.compile` (falls back cleanly where unsupported). |
| `bf16` | bool | `false` | bf16 autocast on the GPU (ignored on the CPU). |
| `fields` | table | `{}` | Per-field overrides, below. |

### `[model.fields."<type>.<field>"]`: per-field overrides

Keys are `"type.field"` for entity fields or `"actions.field"` for action fields; quote them in TOML
because they contain a dot.

| Key | Type | Default | Meaning |
|---|---|---|---|
| `norm` | string | the schema's | Input transform: `none`, `scale`, `log1p` or `symlog` (protocol section 2.3). |
| `scale` | float | the schema's | Scale for `scale`, `log1p` and `symlog`. |
| `drop` | bool | `false` | Remove the field from the model's inputs. |

## `[train]`: PPO training (T1–T4)

| Key | Type | Default | Meaning |
|---|---|---|---|
| `device` | string | `"auto"` | Learner device: `auto`, `cuda` (also ROCm) or `cpu`. |
| `actor_device` | string | `"auto"` | Device actors run the model on. |
| `n_actors` | int | `4` | Actor processes. |
| `envs_per_actor` | int | `64` | Games each actor steps together (one simulator instance with this many envs). |
| `lr` | float | `3e-4` | Learning rate. |
| `gamma` | float | `0.997` | Discount. |
| `gae_lambda` | float | `0.95` | GAE lambda. |
| `clip` | float | `0.2` | PPO ratio clip. |
| `entropy_coef` | float | `0.01` | Entropy bonus weight. |
| `value_coef` | float | `0.5` | Value loss weight. |
| `max_grad_norm` | float | `1.0` | Gradient norm clip. |
| `steps_per_update` | int | `16384` | Decision steps collected per PPO update. |
| `epochs` | int | `2` | Passes over each update's data. |
| `minibatch` | int | `4096` | Steps per minibatch. |
| `max_staleness` | int | `2` | Drop steps collected by a policy more than this many versions old (see below). |
| `target_kl` | float | `0.0` | Stop an update's remaining epochs when an epoch's mean approximate KL exceeds 1.5 × this; `0` = off. |
| `max_game_steps` | int | `10000` | A training game with more decisions (all seats together) than this is cut off and discarded (counted as `truncated`); `0` = no limit. |
| `ema_decay` | float | `0.99` | Exponential moving average of the weights, used for evaluation; `0` = off. It warms up: after version v the decay is min(`ema_decay`, (1 + v) / (10 + v)), so a short run's EMA is not mostly its random initialization. |
| `total_updates` | int | `0` | Stop when the version reaches this (a resumed run counts the updates before it); `0` = run until stopped or the time limit. |
| `time_limit_minutes` | float | `0.0` | Stop after this long (wall-clock time of this session); `0` = no limit. |
| `checkpoint_every` | int | `25` | Save a checkpoint every N updates (and on stop). |
| `seed` | int | `0` | Seed for the trainer's own randomness (minibatch order, actors' sampling and seat assignment, which settings a training seed gets). |
| `bridge` | table | | Remote actors, below. |

**How an update works** (`alphaarena.train`, adapted from AlphaDefect's learner). Actors play
`n_actors × envs_per_actor` games. Every step, each game is at a decision of one seat; the actor runs each
network once on the games whose acting seat it plays (the current policy, and in multiplayer games each
snapshot in use; `[selfplay]`), asks the simulator for the reference bot's moves, and steps every game
together. It sends finished games as one trajectory per seat the current policy played, with each step's
behaviour log-probability, value estimate and the version of the weights that chose it, and the seat's
score and outcome scalars. Each game gets the next unused training seed (`seeds.train_start` up, disjoint
across actors and continuing after a resume) and settings sampled from `[settings.train]`. Games that end
in a simulator error are discarded whole (every seat) and counted (P7), as are games cut off by
`max_game_steps`. The learner collects games until `steps_per_update` fresh steps are in. A step is fresh
when its version is at most `max_staleness` behind the learner's; stale steps are left out of the policy
and value losses but stay in their trajectory, so rewards and GAE run over whole trajectories, and a
trajectory without fresh steps is dropped from learning but still counted in the statistics. Advantages are
normalized over the fresh steps; each of `epochs` passes splits them into minibatches of about `minibatch`
steps: clipped ratio to the behaviour policy, value MSE, entropy bonus, gradient norm clip, and a
minibatch whose gradients are not finite is skipped and counted. After each update the version goes up by
one, the EMA is updated, and weights and EMA (and the snapshot pool's versions) are published (atomically)
for the actors.

**Run directory** (`uv run alphaarena train CONFIG [--run-dir DIR] [--resume DIR|CKPT]`, default
`runs/<config>-<time>`): `run.json` (config, schema hash, git commit and dirty flag, seeds, argv, host,
Python, PyTorch and NumPy versions, device; one entry per session), `metrics.jsonl` (one line per update:
version, env steps, steps/s, losses, approx KL, clip fraction, entropy, explained variance, games, the
current policy's win rate and mean score overall, by settings, and in multiplayer games by what played the
other seats (`score_by_opponent`, each with the fair share 1/seats) and by seat count, mean outcome
scalars, errors, stale steps, dropped trajectories, gradient norm, skipped minibatches, version lag, the
snapshot pool, timing split), `errors.jsonl` (each simulator error: seed, settings, step, message),
`weights.pt` (latest weights and EMA), `pool/vNNNNNN.pt` (multiplayer: the snapshot pool),
`checkpoints/vNNNNNN.pt` (weights, EMA, counters) and `checkpoints/latest.pt` (also the optimizer state and
the snapshot pool), `summary.json`. `--resume DIR` continues the run from `DIR/checkpoints/latest.pt`:
weights, EMA, optimizer, version, counters, seed position and snapshot pool.

### `[train.bridge]`: actors on another machine (T3)

| Key | Type | Default | Meaning |
|---|---|---|---|
| `enabled` | bool | `false` | Accept remote actors. |
| `bind` | string | `"0.0.0.0"` | Address to listen on. |
| `port` | int | `47800` | TCP port. |
| `token_file` | string | — | File holding a shared secret remote actors must present (required when enabled; at least 16 bytes, e.g. `uv run python -c "import secrets; print(secrets.token_hex(32))"`). |

On the other machine: `uv run alphaarena actor CONFIG --connect HOST:PORT --token-file FILE [--actors N]` runs N
actor processes (default `train.n_actors`) with that machine's `[simulator]` and `train.actor_device`. They
check that both sides run the same schema, take seeds from the learner, keep the learner's latest weights
and snapshot pool, and stop when the learner does. Authentication is a challenge-response with the token;
frames are JSON plus raw arrays, never pickle.

## `[selfplay]`: multiplayer self-play (S1, S2)

One network plays every seat of a multiplayer game. For each training game, one seat, chosen uniformly, is
always the current policy (the learner's latest weights); every other seat is drawn independently with
these weights: the current policy, a past snapshot, or the simulator's reference bot. All snapshot seats of
a game play the same snapshot: the actor's active one, drawn uniformly from the pool again each time new
weights arrive (games in progress keep theirs), so a step runs only a few networks however large the pool
is. Only the current policy's seats produce training data; the others are part of the environment. The
learner adds its weights to the pool at version 0 and every `snapshot_every` updates, and keeps the newest
`pool_size`. Single-player games ignore this section (their one seat is always the current policy).

| Key | Type | Default | Meaning |
|---|---|---|---|
| `current` | float | `0.8` | Weight of the current policy for each seat after the first. |
| `snapshot` | float | `0.2` | Weight of a past snapshot. While the pool is empty these seats play the current policy; `0` = no pool. |
| `reference` | float | `0.0` | Weight of the simulator's reference bot (needs the `reference_bot` capability). |
| `snapshot_every` | int | `10` | Add the current weights to the pool every N updates (and at version 0). |
| `pool_size` | int | `8` | Snapshots kept; the oldest is dropped. |

With `current = 0.5, snapshot = 0.25, reference = 0.25` in a 3-seat game, one seat is current and each of
the other two is current half the time, so the current policy plays 2 of the 3 seats on average. Training
metrics report the current policy's score against each mix of opponents (`score_by_opponent`), next to the
fair share.

## `[eval]`: evaluation (E1, E4)

| Key | Type | Default | Meaning |
|---|---|---|---|
| `greedy` | bool | `true` | Play the most likely action (otherwise sample). |
| `use_ema` | bool | `true` | Evaluate the EMA weights. |
| `background` | bool | `true` | Run the background evaluator during training (E4). |
| `every` | int | `10` | Evaluate a new checkpoint every N updates. |
| `games` | int | `200` | Background evaluator: play the first N held-out seeds. |
| `device` | string | `"cpu"` | Device for evaluation. |
| `envs` | int | `64` | Games stepped together. |
| `max_steps` | int | `10000` | Steps per game before it is cut off, to stop runaway games (also `alphaarena check`'s default). |

`uv run alphaarena eval CONFIG --player CKPT|RUN_DIR|random|reference [--opponent CKPT|RUN_DIR|random|reference]
[--seat N] [--seeds held-out|N|FILE] [--settings k=v ...] [--csv OUT] [--json OUT] [--sample] [--no-ema]
[--device D]` plays one game per seed (E1) and writes one CSV row per seed (E3): `seed, settings, seat,
players, opponent, win, result, score, steps, score_0 .. score_{P-1}, <outcome scalars>, error`.
`held-out` is the `[seeds]` evaluation list; `N` its first N seeds; `FILE` a JSON list or one seed per
line. `--settings` overrides `[settings.eval]`; a list value is sampled per seed from the seed, so every
player gets the same settings on the same seed. A checkpoint plays greedily with its EMA weights by default
(`greedy`, `use_ema`). In multiplayer games (S3) the evaluated player sits in seat `seed % players`
(rotating through the seats) or `--seat N`, and `--opponent` (default the reference bot, else random) plays
every other seat; `score` is the evaluated seat's score, `score_s` every seat's, and the outcome scalars are
the evaluated seat's. The summary gives the win rate, the mean score with a 95% interval next to the fair
share, and the split by seat.

## `[sprt]`: paired comparison (E2)

| Key | Type | Default | Meaning |
|---|---|---|---|
| `delta` | float | `0.03` | The difference in win rate the alternative hypothesis asks for. |
| `alpha` | float | `0.05` | False positive rate. |
| `beta` | float | `0.05` | False negative rate. |
| `batch` | int | `200` | Seeds per round between tests. |
| `max_games` | int | `2000` | Stop undecided after this many games. |

## `[sweep]`: settings sweep (T5)

| Key | Type | Default | Meaning |
|---|---|---|---|
| `mode` | string | `"random"` | `grid` (every combination) or `random` (sample `trials` points). |
| `trials` | int | `8` | Short trainings for `random`. |
| `updates` | int | `30` | Updates per short training. |
| `time_limit_minutes` | float | `0.0` | Time limit per short training; `0` = none. |
| `eval_games` | int | `300` | Evaluation games to rank each trial. |
| `space` | table | `{}` | Dotted config key → a list of values, `{ log_uniform = [lo, hi] }` or `{ uniform = [lo, hi] }`. Quote the keys: `"train.lr" = [1e-4, 3e-4]`. |

## `[loop]`: improvement loop (L1–L4)

| Key | Type | Default | Meaning |
|---|---|---|---|
| `plateau_margin` | float | `0.01` | L1: an improvement smaller than this ... |
| `plateau_window` | int | `50` | ... over this many updates is a plateau. |
| `report_games` | int | `50` | L2: games played for a mistake report. |
| `report_top` | int | `20` | L2: decisions listed in the report. |
| `value_drop` | float | `0.25` | L2: flag a choice when the value estimate falls by more than this right after it. |
| `confident_win` | float | `0.7` | L2: flag games the model rated above this, then lost. |
| `trial_updates` | int | `50` | L4: training updates per branch of a hint trial. |
| `log` | string | `"hints/decisions.jsonl"` | L4: where trial results and decisions are appended. |
