# AlphaArena game config

One TOML file per game (PRD C1). It says how to load the simulator, the reward, which hints are on, and
the training, evaluation and improvement-loop settings. Everything about the network's inputs comes
from the simulator's schema; the config only overrides defaults (C2). The loader is
`src/alphaarena/config.mojo`; this page documents every key it accepts.

- Every section and key is optional and has a default, so a minimal config is just `[simulator]`.
- Unknown keys are an error (`unknown config key ...`), so typos do not pass silently. Keys under
  `[settings.*]`, `[simulator.options]`, `[model.fields]` and `[sweep.space]` are free-form.
- A value must have its default's type; an integer is accepted where a float is expected (`lr = 1` means
  `1.0`). Optional paths such as `library` and `eval_file` take strings. The optional `command` takes
  a list of strings. Ranges are
  checked after loading (for example `train.gamma` in [0, 1], `train.clip` in [0, 1)).
- Every command that takes a config also takes `--set KEY=VALUE` (repeatable) to override one key by its
  dotted name, for example `--set train.lr=1e-4 --set simulator.frames=json`. The value is read as JSON
  when it parses (numbers, `true`, lists, quoted strings) and as a plain string otherwise. A number picks
  an entry of an array of tables: `--set reward.shaping.0.weight=0.02`. Overrides are applied, then the
  result is checked like a file.

## Minimal example

```toml
[simulator]
kind = "capi"
library = "target/release/libaa_deckbuilder.so"
```

## Full example

Every section with its keys (values here are illustrative, not recommendations; defaults are listed
in the tables below).

```toml
[simulator]
kind = "capi"                    # capi | pipe | socket | mojo
library = "target/release/libaa_deckbuilder.so"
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
test_start = 90000
test_count = 2400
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
action_types = ["end_turn", "select_card"]
stop_after = ["end_turn"]
max_steps = 3
fields = ["player.hp", "enemy.hp", "enemy[0].block"]
entities_removed = ["enemy"]
game_over = true
only_when = ["end_turn"]
max_actions = 32
others = "reference"
max_other_steps = 200
scratch_envs = 0

[model]
d_model = 128
n_layers = 3
n_heads = 4
ff_mult = 2
name_dim = 0
cat_dim = 16
dropout = 0.0
head_hidden = 256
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
# entropy_coef_final = 0.001
# entropy_decay_start = 1
# entropy_decay_end = 100
value_coef = 0.5
max_grad_norm = 1.0
steps_per_update = 16384
epochs = 2
minibatch = 4096
max_staleness = 2
segment_steps = 32
target_kl = 0.0
max_game_steps = 10000
ema_decay = 0.99
total_updates = 0
total_env_steps = 0
time_limit_minutes = 0.0
checkpoint_every = 25
seed = 0
learner_threads = 0
actor_threads = 0
[train.bridge]
enabled = false
bind = "0.0.0.0"
port = 47800
wait_seconds = 600.0
# token_file = "~/.alphaarena/bridge.token"

[selfplay]
current = 0.8
snapshot = 0.2
reference = 0.0
random = 0.0
frozen = 0.0
frozen_paths = []
snapshot_every = 10
pool_size = 8
snapshot_sampling = "uniform"
snapshot_power = 1.0
curriculum = []

[eval]
greedy = true
use_ema = true
background = true
every = 10
games = 200
device = "cpu"
envs = 64
max_steps = 10000
opponents = ["reference", "random"]
background_device = "cpu"
background_threads = 2
background_nice = 19
best_keep = 3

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
"reward.shaping.0.weight" = [0.0, 0.01]

[league]
games = 30
per_run = 0
anchor = "auto"
bootstrap = 200

[loop]
plateau_margin = 0.01
plateau_window = 50
plateau_stop = false
report_games = 50
report_top = 20
value_drop = 0.25
lookahead_margin = 0.1
confident_win = 0.7
report_rollouts = 4
trial_updates = 50
log = "hints/decisions.jsonl"
```

The configs in `configs/` are working examples: `configs/toy.toml` and `configs/toy_mp.toml` (the
Mojo test games, single-player and for 2 to 4 players) and the three example games
`configs/deckbuilder.toml`, `configs/solitaire.toml` and `configs/hextrade.toml` (3 or 4 players).

## `[simulator]`: loading the simulator

How AlphaArena reaches the simulator (protocol `docs/protocol.md`, sections 5–7). `Sim(cfg, n_envs)`
(`src/alphaarena/sim/__init__.mojo`) reads this section.

| Key | Type | Default | Meaning |
|---|---|---|---|
| `kind` | string | `"mojo"` | `capi`: a shared library with the C interface (section 5.3), loaded in-process. `pipe`: a server process talking on its stdin/stdout (section 6). `socket`: a server on a Unix socket (section 6). `mojo`: one of AlphaArena's built-in Mojo test games. |
| `library` | string | — | `capi`: path to the `.so`, relative to the current directory, such as `"target/release/libaa_deckbuilder.so"`. |
| `module` | string | — | `mojo`: the built-in game, `toy` (toy_duel) or `toy_mp` (toy_market). |
| `command` | list of strings | — | `pipe`: the program and its arguments, started directly (no shell, no placeholders); AlphaArena talks on its stdin/stdout and stops it when the simulator is closed. |
| `socket` | string | — | `socket`: path of the Unix socket to connect to. The server must be started separately. |
| `options` | table | `{}` | Simulator-specific options, passed as JSON to `aa_new` or the `NEW` message. |
| `frames` | string | `"binary"` | `binary`, or `json` for the JSON debug mode (P5): every frame is read through `encode_json`. Slower; needs the `json_frames` capability. |
| `connect_timeout` | float | `30.0` | `socket`: seconds to keep retrying while the socket does not accept connections. |

Every example game ships a server (`target/release/<game>-server`, built by `uv run aa build`). Out of process
through a pipe:

```toml
[simulator]
kind = "pipe"
command = ["target/release/deckbuilder-server", "--stdio"]
```

`alphaarena serve CONFIG (--socket PATH | --stdio) [--once]` serves whatever simulator CONFIG loads, so
the Mojo test games and any `capi` library can also run out of process. Over a socket, start the server
first, then point a config at it (`--once` makes the server exit when the connection closes):

```
./alphaarena serve configs/toy.toml --socket /tmp/toy.sock --once &
```

```toml
[simulator]
kind = "socket"
socket = "/tmp/toy.sock"
```

## `[settings.train]`, `[settings.eval]`: rule-changing settings

Settings are the schema's `settings` (protocol section 2.5), such as character or difficulty, fixed at
reset. Keys are setting names from the schema; names and ranges are checked against it when games are
reset (an unknown name or an out-of-range value is an error). A setting left out takes the simulator's
default.

- A value fixes the setting: `ascension = 10`.
- A list is sampled uniformly for each game: `character = ["ironclad", "silent"]`.

In multiplayer games the setting `players` is the number of seats (protocol sections 2.1 and 2.5), such as
`players = [3, 4]`. It is checked against the schema's `players` range; a game with a fixed seat count
accepts `players` equal to that count even if it does not declare the setting.

`[settings.train]` is used for training games (and by `alphaarena check` and `alphaarena bench`);
`[settings.eval]` for evaluation games. Only these two tables are read.

## `[seeds]`: which games train and which evaluate

Training, validation and final testing use disjoint seeds (PRD E1). Background evaluation, sweeps,
leagues, reports and hint trials use validation seeds. Only request `--seeds test` after choosing the
checkpoint and settings. For paired tests, both configs must reserve the same range.
Numeric seed requests can extend beyond `eval_count`. Both numeric requests and custom files
must stay clear of the training and reserved test ranges.

| Key | Type | Default | Meaning |
|---|---|---|---|
| `train_start` | int | `100000` | Training games use seeds `train_start`, `train_start + 1`, ... |
| `eval_start` | int | `0` | Held-out evaluation seeds are `eval_start .. eval_start + eval_count - 1`. |
| `eval_count` | int | `500` | Default number of validation seeds. |
| `eval_file` | string | — | A JSON file holding a list of seeds; overrides `eval_start` and `eval_count`. |
| `test_start` | int | `90000` | First seed reserved for final scoring. |
| `test_count` | int | `0` | Number of consecutive test seeds. Zero disables the split. Shipped configs set this to 2400. |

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
| `win_only` | bool | `false` | Reward only full wins: the outcome term becomes `win` for score ≥ 1 and `loss` otherwise, so ties and partial scores earn `loss`. Scalar and field terms still apply; use `shaping = []` for a purely sparse reward. Evaluation always reports the game's own scores. |

Each `[[reward.shaping]]` term has exactly one of `field` or `scalar`:

| Key | Type | Default | Meaning |
|---|---|---|---|
| `field` | string | — | `"type.field"`: an entity field, summed over the entities of that type in each frame. |
| `scalar` | string | — | An outcome scalar name (the schema's `outcome.scalars`), the seat's own value; applied at the end of the game only. |
| `weight` | float | `0.0` | Multiplier. |
| `kind` | string | `"delta"` | For `field` terms: `delta` or its alias `potential` (potential-based on the change between frames, consistent with `gamma`), or `value` (the value itself, every step). |

**Formulas.** The learner computes rewards from the frames it trains on, so actors need no reward
settings. Rewards are per **trajectory**: one seat's decisions in one game, in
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

**Elapsed time.** With `train.duration_field`, PPO uses `gamma ** duration` in the value bootstrap,
advantage trace and potential difference. The terminal outcome and scalar rewards are paid at the
end of the final action and receive its discount too. The trace parameter `gae_lambda` remains per
decision. Use a finite nonnegative duration in raw simulator units, before feature scaling. Instant
actions have discount 1. Only enable this for known durations. A predicted wait that might be cut
short by a random event is unsuitable. This setting does not change evaluation scores.

**Cut games.** With `train.truncation = "bootstrap"`, a game cut at `train.max_game_steps` keeps its
decisions. It has no outcome, so the terminal and `scalar` terms are 0, field terms assume the
potential did not change after the last decision (F(s_T) = F(s_{T-1})), and GAE starts from a bootstrap
value instead of 0: the model's value of the cut position for the seat to act there, otherwise the
seat's last decision's value. Training statistics count these games as `bootstrapped` and their
trajectories as `bootstrapped_trajectories`; `win_rate` and `score` count them as score 0.

## `[hints]`: hints

| Key | Type | Default | Meaning |
|---|---|---|---|
| `disable_groups` | list of strings | `[]` | `hint_group` tags (H1) whose fields are removed from the model's inputs, to compare with and without them. `"lookahead"` switches off the lookahead hints below (they are then not computed at all); `"public_history"` switches off `[history]`. |
| `lookahead` | table | | Generic lookahead hints, below. |

### `[hints.lookahead]`: generic lookahead hints (H2)

For simulators with `snapshot_restore`, the provider in `src/alphaarena/hints/lookahead.mojo` snapshots
the game and tries each legal action followed by a short continuation. It restores the original
environment between candidates and again before releasing the snapshot. Comparing the results
with the starting frame produces extra action fields named `la_*` that the network can use.

| Key | Type | Default | Meaning |
|---|---|---|---|
| `enabled` | bool | `false` | Compute lookahead hints. |
| `forbid_private_state` | bool | `false` | Reject snapshot hints on schemas declaring privileged fields. Enabled in Solitaire. This cannot detect hidden RNG or undeclared state. |
| `policy` | string | `"action_types"` | How the acting seat continues after the candidate action: `action_types` (below), `reference` (the simulator's reference bot, needs `reference_bot`), or `first` (always the first legal action). |
| `action_types` | list of strings | `[]` | For `policy = "action_types"`: take the first legal action of the first of these types that has one (such as `["end_turn"]`). When none is legal, the lookahead stops there. |
| `max_steps` | int | `1` | At most this many continuation steps of the acting seat after the candidate action (`0`: read the state right after it). |
| `stop_after` | list of strings | `[]` | Action types that end the lookahead: once the acting seat has taken one (the candidate action included), it stops at the seat's next decision, so "end the turn" reads the start of the next turn whichever action was tried. In multiplayer games it stops at the seat's next decision at which one of these types is legal (its next turn); the seat's decisions before that, such as answering another seat's offer, are played by the `others` rule. |
| `fields` | list of strings | `[]` | `"type.field"`: the change of that field summed over the entities of the type becomes `la_delta_<type>_<field>`. `"type[i].field"`: entity i's field (0 when there is no entity i) becomes `la_delta_<type><i>_<field>`; in multiplayer games entity 0 of a per-seat type is the acting seat by convention, so `"seat[0].points"` is its own points. Float and bool fields only, not privileged ones; the delta keeps the field's input transform (`[model.fields."actions.la_..."]` overrides it). |
| `entities_removed` | list of strings | `[]` | Entity types whose drop in count becomes `la_removed_<type>` (negative when entities were added). |
| `game_over` | bool | `true` | Add `la_win` and `la_loss`: when the game ended during the lookahead, the acting seat's score (1 win, a share for a tie) and 1 minus it; otherwise 0. |
| `only_when` | list of strings | `[]` | Compute only for frames that contain an action of one of these types (empty = every frame). Other frames get zeros. |
| `max_actions` | int | `0` | Skip frames with more legal actions than this (0 = no limit). |
| `others` | string | `"reference"` | Multiplayer: how the other seats play when the continuation reaches their decisions: `reference` (their reference bot), `policy` (the same rule as the acting seat), `first`, or `stop` (the lookahead ends there). Ignored in single-player games. |
| `max_other_steps` | int | `200` | Multiplayer: at most this many steps of other seats per lookahead; the lookahead stops when they run out. |
| `scratch_envs` | int | `0` | Compatibility setting. Native lookahead reuses the current environment. |

Every lookahead adds `la_error`: 1 when the simulator failed during it (a game-level error during the continuation,
or a failed call); the action's other hint fields are then 0. Errors never stop training or evaluation and
are counted. Fields come in this order: the `fields` deltas, the `entities_removed` counts, `la_win` and
`la_loss`, `la_error`. All have `hint_group = "lookahead"`. Checkpoints match them by name like any input
(M3): switching them on for a checkpoint trained without them starts their weights at zero, so its outputs
do not change until training uses them.

**How a lookahead reads the game.** Frames are encoded from the acting seat's perspective (protocol P8), so
deltas are read only from the acting seat's own frames: the last frame of the acting seat reached during
the lookahead, compared with the frame being hinted. When the game ends, the frames before the end count
(a finished game has no frame) and `la_win` / `la_loss` say how it ended; when no frame of the acting seat
followed the candidate action (another seat's turn ran out of `max_other_steps`, or `others = "stop"`), the
deltas are 0. A lookahead stops at the first of: the game ends; `stop_after` as above; `max_steps`; the
policy has no action; `others = "stop"` or `max_other_steps` at another seat's decision.

**Cost.** Every hinted frame costs one snapshot, a restore per lookahead and the lookahead's steps.
Training metrics carry the actors' hint time and hinted decisions, and `alphaarena bench CONFIG --hints`
measures the cost per decision with random play (`us.hints` in its JSON). The continuations take about 5.5
simulator steps per decision in the deckbuilder, 16 in solitaire and 155 in hextrade (the other seats'
turns; 10 with `max_steps = 0, others = "stop"`) with the example configs' blocks.

**Hidden information.** A lookahead plays the real game forward from a snapshot that includes the RNG, so
chance (draws, dice, the enemies' next moves) comes out as it will in the game, and other seats' moves depend
on their hidden hands. Lookahead hints can carry information the acting seat could not see; whether they
help is for a hint trial (L4) to decide, and evaluation computes them the same way.

Example (`configs/deckbuilder.toml`): for each action in a fight, take it, end the turn, and read the start of
the next turn.

```toml
[hints.lookahead]
enabled = true
policy = "action_types"
action_types = ["end_turn", "select_card"]  # a card's own choice (rummage, ...) takes the first card
stop_after = ["end_turn"]
max_steps = 3
fields = ["player.hp", "enemy.hp"]           # la_delta_player_hp, la_delta_enemy_hp
entities_removed = ["enemy"]                 # la_removed_enemy
only_when = ["end_turn"]                     # fight decisions only
```

In a multiplayer game (`configs/hextrade.toml`), the acting seat ends its turn, the other seats play theirs
with the reference bot, and the lookahead reads the acting seat's next turn from its own perspective:

```toml
[hints.lookahead]
enabled = true
action_types = ["end_turn", "trade_with", "cancel"]
stop_after = ["end_turn"]
max_steps = 3
others = "reference"
fields = ["resource.held", "seat[0].points", "seat.points"]
only_when = ["end_turn"]
max_actions = 64
```

## `[history]`: native public action history

A bounded per-seat record that AlphaArena keeps itself, for any game (see
[assistance.md](assistance.md)). Each seat keeps its own last `length` decisions: a public key of the
observation it acted on (a hash of every non-privileged value of the raw frame and its legal actions)
and the action it took. It resets at every game reset and is copied with a simulator snapshot.

| Key | Type | Default | Meaning |
|---|---|---|---|
| `enabled` | bool | `false` | Add the entity type `aa_history` (one row per remembered decision, newest first: `age`, `action_type`, `same_key`, `revisit`) after all simulator entity types. |
| `length` | int | `8` | Decisions remembered per seat, 1 to 64. |
| `repeat_field` | bool | `true` | Also add the action field `aa_repeats`, last: how often this seat took the same action from the same public key within the window. `eval.repeat_penalty` uses it when history is on. |

This is separate from game-provided memory such as Solitaire's `memory` setting and its `history` hint
group. A checkpoint trained with history needs it at evaluation too; `eval` reports the difference in
`assistance_mismatches`.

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
| `dropout` | float | `0.0` | In [0, 1). PPO requires zero so actor and learner probabilities match. |
| `head_hidden` | int | `256` | Hidden width of the policy and value heads. |
| `fields` | table | `{}` | Per-field overrides, below. |
| `privileged_critic` | bool | `true` | Give the value head the schema's privileged fields. `false` drops them, for an ablation of the private critic. The policy never sees them either way. |
| `bf16` | bool | `false` | Use RDNA 4 matrix instructions for eligible GPU projections and their gradients. Requires a gfx1200 or gfx1201 build and matching GPU. |
| `gpu_embeddings` | bool | `false` | Build public entity and action embeddings and their gradients on the GPU. Needs full-width names and no privileged reference fields. Otherwise the CPU builds the embeddings. |
| `gpu_value` | bool | `false` | Compute the pooled value head and its gradients on the GPU. Supports numeric fields and up to 64 categorical labels in total across privileged fields. Privileged references or larger private vocabularies keep this head on the CPU. |
| `token_group` | string | `""` | Optional public float field named `entity.field` for grouping tokens before the transformer. See below. |
| `pool_value` | bool | `false` | For numeric privileged fields, pool inputs before the CPU critic's linear projections. The device head already pools them. |
| `attention`, `compile` | | `"auto"`, `false` | Accepted for older configurations and ignored by the native model. |

The default uses float32. On a GPU the transformer, policy head and public reference projections
run on the device for a batch of frames. Single-frame prediction (evaluation and planning) uses
the CPU. See [the default GPU measurements](results/gpu-training.md).

Mixed precision rounds matrix inputs to bfloat16 for projections with both widths divisible by
32, including the backward pass. The transformer caches both orientations of eligible 64-aligned
weights in its existing transpose buffer. Accumulation, master weights, Adam state, the value head,
attention probabilities and checkpoint tensors remain float32. On projections with both widths
divisible by 128, a single GPU kernel shares input tiles across waves to accumulate both the
matrix gradient and the FP32 bias gradient. For these feed-forward layers with more
than 32 rows, both the second projection and its weight gradient read the same bfloat16
GELU output. The pre-activation stays float32 for the derivative. This saves transfers
without changing how the memory budget splits a minibatch. The reduction order can
differ from FP32 training.
CPU devices ignore `bf16`. GPU devices on unsupported targets reject it. Expect rounding differences
and potentially different sampled games. The flags leave the policy's access to private fields
unchanged. [The STS2 timing pilot](../benchmarks/speed/sts2.md) exercises these options together.

**Grouping tokens.** Set `model.token_group` to a public entity field, such as
`"record.group"`. Values are integers in the range from zero through the number of entities
of that type in this frame. Zero keeps a row separate. Rows with the same positive value
share one transformer input, the mean of their embeddings after reference projections.
The grouping field is used only for routing and must have no hint group or field overrides.
The step token and other entity types stay separate. Pooling over transformer outputs gives
each group one vote. Action slots and the critic read their original indices, which map to
a shared contextual vector for grouped rows. Keep independently selectable items separate
and supply an explicit count if multiplicity matters. This changes the model and requires
training with the chosen grouping.

A checkpoint loads only into a network
with the same `d_model`, `n_heads`, `ff_mult`, `head_hidden`, `n_layers`, `name_dim`, `cat_dim` and `token_group`.
A model player (`eval`, `compare`, `league`, a planner's checkpoint continuation) takes these from the config
saved in its checkpoint, so checkpoints trained with `--set model.*` overrides play each other without repeating them.
Parameters are matched by name (M3): an input parameter the checkpoint lacks (a new field, action type or
slot) starts at zero weight, and parameters the network no longer has are ignored. A checkpoint is refused
(M4) when an entity or action type uses a different name list, a slot points at a different entity type,
a parameter's size changed, or a core parameter (attention layers, heads) is missing.

### `[model.fields."<type>.<field>"]`: per-field overrides

Keys are `"type.field"` for entity fields or `"actions.field"` for action fields; quote them in TOML
because they contain a dot. A key that names no field is an error, except `"actions.la_*"` (lookahead
hint fields that may be off).

| Key | Type | Default | Meaning |
|---|---|---|---|
| `norm` | string | the schema's | Input transform: `none`, `scale`, `log1p` or `symlog` (protocol section 2.3). |
| `scale` | float | the schema's | Scale for `scale`, `log1p` and `symlog`. |
| `drop` | bool | `false` | Remove the field from the model's inputs. |

## `[train]`: PPO training (T1–T4)

| Key | Type | Default | Meaning |
|---|---|---|---|
| `device` | string | `"auto"` | Learner device. `auto` and `cpu` use CPU. `gpu`, `cuda` and `rocm` use the default GPU. Append `:N` to select a device index. A GPU pays off from about 20 tokens per frame; see [the measurements](results/gpu-training.md). |
| `actor_device` | string | `"auto"` | The same for the actors' copies of the model. GPU actors pay off from about 60 tokens per frame (hextrade, Catanatron, Othello, solitaire). |
| `gpu_optimizer` | bool | `false` | Run Adam, the moving average and gradient norm partial sums for device parameters on the GPU. The host combines norm partials and handles CPU parameters. Works with PPO, hybrid imitation and `clone`. |
| `gpu_loss` | bool | `false` | Compute clipped PPO, entropy and value loss in float64 on the GPU when both device embeddings and the device critic are active. Otherwise the loss stays on the host. |
| `batch_games` | bool | `false` | Group resets by settings, then encode, ask for reference actions and step the live environments together. Works with mixed multiplayer seats. Lookahead and multiplayer jobs with delayed resets keep the per-game loop. |
| `pair_actors` | bool | `false` | Run each pair of local actors in one process and combine their inference batches. Requires an even actor count, single-player C API games, `batch_games`, no bridge, no lookahead and no reset delay. |
| `reset_overlap` | int | `0` | With grouped games, let the active games take this many turns before reading a newly reset game. Useful when the simulator can schedule resets asynchronously. |
| `overlap` | bool | `false` | Start one rollout job ahead while PPO trains on the previous batch. Requires `max_staleness >= 1`. |
| `device_memory_mb` | int | `2048` | GPU memory budget for the learner in MiB, plus runtime overhead. Minibatches split when needed. A single frame and the model state must fit. Device Adam needs three extra parameter buffers and space for partial sums. |
| `actor_device_memory_mb` | int | `512` | The same for each actor process with `actor_device` on a GPU. Budget one learner allowance plus one actor allowance per process and runtime overhead. Pairing halves the number of actor processes. |
| `n_actors` | int | `4` | Local actors collecting games for each version. |
| `envs_per_actor` | int | `64` | Maximum simultaneous games per logical actor. Paired actors allocate twice this many environments per process. |
| `lr` | float | `3e-4` | Learning rate (Adam). |
| `gamma` | float | `0.997` | Discount per decision of the seat, or per time unit with `duration_field`. |
| `duration_field` | string | `""` | Optional float action field giving the exact elapsed time of a single-player transition. See [Idle Factory](../games/idle_factory/README.md). |
| `gae_lambda` | float | `0.95` | GAE lambda. |
| `clip` | float | `0.2` | PPO ratio clip, in [0, 1). |
| `entropy_coef` | float | `0.01` | Initial entropy bonus weight. |
| `entropy_coef_final` | float | omitted | Final entropy bonus weight, from zero through `entropy_coef`. Omit for a constant weight. |
| `entropy_decay_start` | int | `1` | Global PPO update that uses the initial weight and starts the decay. |
| `entropy_schedule` | string | `"linear"` | Shape of the decay from `entropy_coef` to `entropy_coef_final`: `linear`, `cosine` (slow, fast, slow) or `exponential` (geometric; both weights must be positive). |
| `entropy_decay_end` | int | omitted | Global PPO update that first uses the final weight. Required with `entropy_coef_final` and must be greater than `entropy_decay_start`. |
| `value_coef` | float | `0.5` | Value loss weight. |
| `value_norm` | bool | `false` | Normalize value targets (PopArt): the value head predicts (return - mean) / std, with the mean and standard deviation of the targets tracked across updates (10% of the way to each batch's), and its output layer rescaled whenever they change so that no prediction moves. The value loss is measured in those standard deviations. Checkpoints keep the statistics. |
| `max_grad_norm` | float | `1.0` | Gradient norm clip. |
| `steps_per_update` | int | `16384` | Current-policy decisions collected per PPO update. |
| `epochs` | int | `2` | Passes over each update's data. |
| `minibatch` | int | `4096` | Steps per minibatch. |
| `max_staleness` | int | `2` | Steps chosen by weights more than this many versions behind the learner's are left out of the losses (they stay in their trajectory for rewards and GAE). |
| `segment_steps` | int | `32` | Cut the GAE trace every this many decisions of a seat's trajectory (see below); `0` = no cuts. |
| `target_kl` | float | `0.0` | Stop an update's remaining epochs when an epoch's mean approximate KL exceeds 1.5 × this; `0` = off. |
| `max_game_steps` | int | `10000` | A training game with more decisions (all seats together) than this is cut off and discarded (counted as `truncated`); `0` = no limit. |
| `truncation` | string | `"discard"` | What happens to a cut game: `discard` it, or `bootstrap`: keep its decisions and bootstrap their returns from the value of the cut position (see Cut games under `[reward]`). |
| `ema_decay` | float | `0.99` | Exponential moving average of the weights, used for evaluation; `0` = off. It warms up: after version v the decay is min(`ema_decay`, (1 + v) / (10 + v)), so a short run's EMA is not mostly its random initialization. |
| `total_updates` | int | `0` | Stop when the version reaches this (a resumed run counts the updates before it); `0` = run until stopped or the time limit. |
| `total_env_steps` | int | `0` | Absolute environment step target including prior sessions. Stop after the first complete update reaching it. Zero disables this limit. |
| `time_limit_minutes` | float | `0.0` | Stop after this long (wall-clock time of this session); `0` = no limit. |
| `checkpoint_every` | int | `25` | Save a checkpoint every N updates (and on stop). |
| `seed` | int | `0` | Seed for the trainer's own randomness (minibatch order, actors' sampling and seat assignment). |
| `learner_threads` | int | `0` | CPU threads for the PPO update: each minibatch's samples are split between threads, each accumulating its own gradient, and the sums are added in a fixed order, so a given thread count is deterministic. `0` = all logical cores. With `device = "gpu"` they run any host embedding and value work. |
| `actor_threads` | int | `0` | Threads each local actor uses for the forward passes of one round of decisions (one per live game); the games still start, sample and step in env order, so results do not depend on it. `0` = the logical cores divided by `n_actors`. |
| `bridge` | table | | Remote actors, below. |

**How an update works** (adapted from AlphaDefect's learner and actor). Training proceeds in versions, and
collection is synchronous by default. For each version the learner publishes its weights and hands out **actor
jobs**, each naming the weights' version, at most one pool member (a snapshot or a frozen checkpoint)
with the stage's opponent weights and settings (`[selfplay]`), a first
training seed, a seed stride and a number of decisions to collect. Local and remote actors run the same
jobs. An actor loads exactly that version (a mismatch is an error), starts games on its envs until enough
decisions are in flight, and plays every game it started to the end, so a job returns only complete
games. Each game takes the next training seed of its stride (`seeds.train_start` up, disjoint across jobs
and continuing after a resume), settings sampled from `[settings.train]` by the seed, and a seat
assignment. Every step, the acting seat's player chooses: the current policy and the snapshot sample from
their policies (with lookahead hints added when they are on), the reference bot asks the simulator. Only
the current policy's decisions are kept, each with its frame, action, behaviour log-probability, value
estimate and the version that chose it, and when a game ends each current-policy seat's trajectory gets
its score and outcome scalars. Games that end in a simulator error (P7) or are cut off by
`max_game_steps` are discarded whole and counted; when discarded games reach 32 and four times the
finished games, whichever is larger, the job fails with an error. A job's result travels as one bounded binary message that
embeds each decision's frame in the protocol's binary format (section 3.1).

With `train.pair_actors`, adjacent actors share a model and simulator process. Each
keeps its own seed stride, decision quota, error counters and bounded reply. The learner
still receives one reply per logical actor in order. The two actors report the same
process timings. This can reduce GPU launches when only a few games remain active.
The larger simulator batch can also leave fewer CPU cores busy.

`train.reset_overlap` leaves new games out of observation and action batches for a fixed
number of turns while a pipe simulator works on their initial states. The first round
starts immediately. If no game is ready the actor waits for the next scheduled group.
This changes when games finish and therefore the ordering of training samples. A simulator
that blocks until every reset completes gains no concurrency from this option.

**Overlapped collection.** With `train.overlap`, the first two batches use the initial policy.
Thereafter the behavior policy is one learner version behind. This changes the data seen by PPO.
The seed ranges remain disjoint. The checkpoint records the pending job and `inflight/` holds
its weights and opponents. Keep this directory beside `checkpoints/` when moving a run.
Resume replays the matching job. An older checkpoint or missing job starts with current weights
at the saved next seed. The learner reports `behavior_version`, `lag_mean` and `stale_steps`.
In this mode `t_collect` measures the remaining wait for actors. Actor and learner times overlap
and cannot be added to estimate wall time. Set both thread counts to avoid CPU contention.

**Batched simulators.** Games retain separate random streams. Grouping can change the order
of resets across settings. Simulator observations must depend only on their own game state.
The STS2 adapter, for example, subtracts the process-wide combat count at reset.

**Device optimizer.** During an update the learner keeps parameters, gradients, Adam moments
and the moving average for device computations on the GPU. The host state is synchronized at
update boundaries for evaluation, checkpointing and resume. The norm uses float32 partial sums
and a float64 final sum, so an extremely large gradient can overflow a partial and skip the step.

The learner computes rewards per trajectory (the formulas above) and GAE over each seat's whole game.
A step is **fresh** when its version is at most `max_staleness` behind the learner's; with synchronous
jobs that is normally every step. Advantages are normalized over the fresh steps; each of `epochs` passes
shuffles them into minibatches of `minibatch` steps: clipped ratio to the behaviour policy, squared value
error against the GAE return, entropy bonus, gradient norm clip, Adam. A minibatch whose loss or gradients
are not finite is skipped and counted. Then the EMA is updated and the version goes up by one.

**Segments.** Games are always played and rewarded whole. `segment_steps` only cuts the GAE trace inside a
seat's trajectory every `segment_steps` decisions: the TD error at a cut still bootstraps from the next
decision's value, but the advantage no longer sums later TD errors across it. Shorter segments lean more
on the value estimate; `0` sums over the whole game. `metrics.jsonl` reports `segments` (cuts) per update.

Entropy scheduling counts PPO updates from 1 and continues from the restored version on resume.
The weight stays at the initial value through the start update and at the final value from the end
update onward. Each `metrics.jsonl` entry records the applied weight as `entropy_coef`.

**Run directory** (`./alphaarena train CONFIG [--run-dir DIR] [--resume DIR|CKPT]`, default
`runs/<game>-<time>`): `run.json` (one entry per session), `metrics.jsonl` (one line per update: `version`, `env_steps`, `elapsed_s`, the losses (`loss_pi`,
`loss_v`), `entropy`, `approx_kl`, `clip_frac`, `grad_norm`, `explained_variance`, minibatches and
`skipped` ones, `epochs` and `early_stop`, `entropy_coef`, `lr`, the update's size (`steps`,
`fresh_steps`, `stale_steps`, `segments`, `dropped_games`), `lag_mean`, games, errors and hint cost),
`errors.jsonl` (simulator errors), `checkpoints/vNNNNNN.aa` and `checkpoints/latest.aa`,
`pool/vNNNNNN.aa`, `pool/frozen/` and `pool/index.json` (multiplayer: the opponent pool and its
provenance, `[selfplay]`), `summary.json` (why and where it stopped), and the
background evaluator's files (`[eval]`). A run directory that already has a checkpoint is refused without
`--resume`.
A checkpoint holds the weights, the EMA, the Adam moments, the step counter, the trainer's RNG state and
a JSON metadata record (version, counters). It is AlphaArena's own format; PyTorch `.pt` checkpoints from
before the native port do not load. `--resume DIR` continues the run from `DIR/checkpoints/latest.aa`
(a checkpoint path also works): weights, EMA, optimizer, version and counters. Stop reasons are
`total_updates`, `time_limit`, `plateau` (`[loop] plateau_stop`) and `signal`.

### `[train.bridge]`: actors on another machine (T3)

| Key | Type | Default | Meaning |
|---|---|---|---|
| `enabled` | bool | `false` | Accept remote actors. |
| `bind` | string | `"0.0.0.0"` | Address to listen on. |
| `port` | int | `47800` | TCP port. Use 0 to pick a free port. |
| `wait_seconds` | float | `600.0` | How long the learner waits for a connection if no workers are available. |
| `token_file` | string | — | File holding a shared secret remote actors must present (required when enabled; at least 16 bytes without surrounding whitespace, e.g. `openssl rand -hex 32 > bridge.token`; `~` is expanded). |

On the other machine: `./alphaarena actor CONFIG --connect HOST:PORT --token-file FILE [--actors N]` runs
N actor processes, each one worker connection, with that machine's `[simulator]`. Both sides authenticate
with HMAC-SHA256 over the token (libcrypto, loaded at run time). At each dispatch the learner accepts new
workers and sends each worker a job with its weights and optional snapshot. The learner waits for
every reply before the next dispatch. With `train.overlap` it can train on the previous batch while
the workers play. The schema must match on both sides. Messages carry only data (JSON metadata
and protocol frames). The learner checks their size and validates received trajectories.
Authentication does not encrypt the connection. Use a trusted network or a secure tunnel.

## `[selfplay]`: opponent pool, mixtures and curriculum (S1, S2)

One network plays every seat of a multiplayer game. For each training game, one seat, chosen uniformly, is
always the current policy (the learner's latest weights). Every other seat draws its player independently
with the weights below. Only the current policy's seats produce training data; the others are part of the
environment. Single-player games ignore this section (their one seat is always the current policy).

| Opponent | Key | What plays the seat |
|---|---|---|
| Current policy | `current` | The learner's latest weights. These seats train too. |
| Historical snapshot | `snapshot` | A past version of this run from `RUN/pool/`. The learner adds its weights at version 0 and every `snapshot_every` updates, and keeps the newest `pool_size`. |
| Frozen opponent | `frozen` | A checkpoint named in `frozen_paths`, linked into `RUN/pool/frozen/` when the run starts. It is never evicted and never changes, even if its source run trains on. |
| Scripted player | `reference`, `random` | The simulator's reference bot (needs the `reference_bot` capability), or a uniformly random legal action. |

| Key | Type | Default | Meaning |
|---|---|---|---|
| `current` | float | `0.8` | Weight of the current policy for each seat after the first. |
| `snapshot` | float | `0.2` | Weight of a historical snapshot. `0` here and in every curriculum stage = no pool. |
| `reference` | float | `0.0` | Weight of the simulator's reference bot. |
| `random` | float | `0.0` | Weight of random play. |
| `frozen` | float | `0.0` | Weight of a frozen checkpoint. Needs `frozen_paths`. |
| `frozen_paths` | list of strings | `[]` | Checkpoint files or run directories (their `checkpoints/latest.aa`). None of them may appear in `[eval] opponents`. |
| `snapshot_every` | int | `10` | Add the current weights to the pool every N updates (and at version 0). |
| `pool_size` | int | `8` | Snapshots kept; the oldest is dropped. |
| `snapshot_sampling` | string | `"uniform"` | Which pool member a job gets, among snapshots and among frozen checkpoints: `uniform`; `recent` (weight rank ^ `snapshot_power`, the newest ranked highest); or `hard` (weight (1 - s) ^ `snapshot_power`, where s is the current policy's recent mean score against the member, 0.5 until it has 32 games). |
| `snapshot_power` | float | `1.0` | Sharpness of `recent` and `hard`. `0` = uniform. |
| `curriculum` | list of tables | `[]` | Stages that replace the weights and settings from a given version on (below). |

The weights need not sum to one. With `current = 0.5, snapshot = 0.25, reference = 0.25` in a 3-seat game,
one seat is current and each of the other two is current half the time, so the current policy plays 2 of
the 3 seats on average.

**One checkpoint opponent per job.** An actor job names at most one pool member, a snapshot or a frozen
checkpoint, so an actor runs at most two networks however large the pool is. The learner picks a member
for each actor at each update: the kind in proportion `snapshot : frozen`, then the member by
`snapshot_sampling`. In that job's games the seat weight `snapshot + frozen` goes to that member. The
split between snapshots and frozen checkpoints is therefore exact only on average over actors and updates.
A job without a member (an empty pool) leaves both out of the draw.

**Curriculum.** Each stage is a table with `from` (the first version, that is the update count, it applies
to; stages are listed in increasing `from`), any of the five weights (a weight left out keeps its
`[selfplay]` value), an optional `ramp` (updates over which the weights move linearly from the previous
stage's weights, or from the `[selfplay]` weights for the first stage) and optional `settings` (merged
over `[settings.train]` while the stage is in force, for example to start on two seats). Before the first
stage the `[selfplay]` weights apply. The schedule depends only on the version, so a resumed run continues
the same stage.

```toml
[[selfplay.curriculum]]             # versions 0 to 19: two seats, against the reference bot
from = 0
current = 0.0
snapshot = 0.0
reference = 1.0
settings = { players = 2 }

[[selfplay.curriculum]]             # from version 20: over 10 updates, move to the [selfplay] mixture
from = 20
ramp = 10
```

The same on the command line:
`--set 'selfplay.curriculum=[{"from":0,"current":0,"snapshot":0,"reference":1,"settings":{"players":2}},{"from":20,"ramp":10}]'`.

**What is tracked.** Each line of `metrics.jsonl` reports the current policy's seats, as
`{n, score, win_rate, fair}` (`fair` is the mean fair share, 1 / players):

- `score_by_opponent`: by the kinds in the other seats, such as `current+reference` or `random+frozen`.
- `score_by_seat`: by seat and seat count, such as `seat 2 of 3`.
- `score_by_member`: by the pool member met, such as `snapshot:v000010` or `frozen:RUN-v000050`.
- `selfplay`: the stage in force (`stage`, -1 before the first), its `mix` and `settings`, and the
  `members` handed to the actors.
- `forgetting`: the largest fall, over pool members, of the current policy's edge from its peak. A
  member's edge is the recent mean score against it minus the fair share, averaged over about the last 128
  games; the peak counts once the member has 32 games. Zero means the policy does at least as well
  against every member as it ever did. The average is noisy, so read small values as zero.

**Pool provenance.** `RUN/pool/index.json` lists every member: `id`, `kind` (`snapshot` or `frozen`),
`version` and `env_steps` at capture (snapshots), `file`, `source` (the path it was linked from),
`origin` (the run directory that first captured it), `captured` (time), and the results above (`games`,
`score`, `fair`, `edge`, `peak`, `forgetting`). The same list is in the checkpoint metadata, so `--resume`
restores the members with their results; resuming into another `--run-dir` links the files there and
records where they came from. Keep `pool/` with a run's checkpoints.

**Reproduce on `toy_mp`, then `hextrade`.** Check a mixture on the small game first (about a minute on a
CPU), including a resume, before spending GPU time on the hex game:

```bash
uv run alphaarena train configs/toy_mp.toml --run-dir runs/base --set train.total_updates=20
uv run alphaarena train configs/toy_mp.toml --run-dir runs/mix --set train.total_updates=20 \
    --set selfplay.random=0.1 --set selfplay.frozen=0.2 --set 'selfplay.frozen_paths=["runs/base"]' \
    --set selfplay.snapshot_sampling=hard \
    --set 'selfplay.curriculum=[{"from":0,"current":0,"snapshot":0,"frozen":0,"reference":1,"settings":{"players":2}},{"from":10,"ramp":5}]'
uv run alphaarena train configs/toy_mp.toml --resume runs/mix --set train.total_updates=40 \
    --set selfplay.random=0.1 --set selfplay.frozen=0.2 --set 'selfplay.frozen_paths=["runs/base"]' \
    --set selfplay.snapshot_sampling=hard \
    --set 'selfplay.curriculum=[{"from":0,"current":0,"snapshot":0,"frozen":0,"reference":1,"settings":{"players":2}},{"from":10,"ramp":5}]'
jq -c '{version, stage: .selfplay.stage, mix: .selfplay.mix, forgetting}' runs/mix/metrics.jsonl
jq '.members[] | {id, kind, games, edge, source}' runs/mix/pool/index.json
jq -c '{version, score, exploitability, forgetting: .forgetting.max}' runs/mix/eval.jsonl
uv run alphaarena league configs/toy_mp.toml --players runs/mix runs/mix/pool runs/base reference random \
    --per-run 3 --out runs/mix-league
```

After the resume, `pool/index.json` must still list `frozen:base-latest` with more games than before, and
the snapshots must carry their `origin`. Then use the same `--set` options with `configs/hextrade.toml`.

## `[eval]`: evaluation (E1, E4)

| Key | Type | Default | Meaning |
|---|---|---|---|
| `greedy` | bool | `true` | Play the most likely action. When disabled (or with `--sample`), actions are sampled with a random stream seeded by the deal. |
| `repeat_penalty` | float | `0.0` | Subtract this many logits per use of an action on the same visible board. Reads the action field `repeat_count`. In Solitaire it requires `settings.eval.memory=1`. |
| `use_ema` | bool | `true` | Evaluate the EMA weights. |
| `background` | bool | `true` | Run the background evaluator during training (E4, below). |
| `every` | int | `10` | Schedule a background evaluation every N updates. Skip that version if the previous evaluation is still running. |
| `games` | int | `200` | Background evaluator: play the first N held-out seeds. |
| `max_steps` | int | `10000` | Steps per game before it is cut off (and counted as an error), to stop runaway games. |
| `opponents` | list of strings | `["reference", "random"]` | Multiplayer: the fixed opponents (S3) the background evaluator plays against, each in turn; the first one ranks (best checkpoints). `reference`, `random`, a checkpoint or a run directory; `reference` is left out when the simulator has no reference bot. This panel is held out: it is never filled from the pool, and a checkpoint in `[selfplay] frozen_paths` is rejected here. |
| `best_keep` | int | `3` | Background evaluator: keep the best N evaluated versions as checkpoints in `run_dir/best/`; `0` = none. |
| `device`, `envs` | | `"cpu"`, `64` | Model device and maximum active environments for `eval`. With multiple games, `cpu` and `auto` parallelize checkpoint predictions on the CPU. `gpu` batches the evaluated checkpoint's turns on the GPU. Single-game runs, opponents and planners use the CPU. Games advance round-robin with one random stream per seed. |
| `background_nice` | int | `19` | Background evaluator: niceness added to its process, so it runs on CPU time training leaves; `0` = the training's priority. |
| `background_device`, `background_threads` | | `"cpu"`, `2` | The background evaluator runs up to `envs` games together. `background_device` selects CPU or batched GPU inference for the checkpoint. `background_threads` limits CPU inference and GPU host work. Zero uses all logical cores. Set `envs = 1` for serial CPU play. |

`./alphaarena eval CONFIG --player CKPT|RUN_DIR|random|reference [--opponent CKPT|RUN_DIR|random|reference]
[--seat N] [--seeds held-out|test|N|FILE] [--settings k=v ...] [--csv OUT] [--json OUT|-] [--sample]
[--device DEVICE] [--envs N] [--temperature T] [--no-ema] [--max-steps N]` plays one game per seed (E1) and writes one CSV row per seed
(E3): `seed, settings, seat, players, opponent, win, result, score, steps, score_0 .. score_{P-1}, <outcome
scalars>, error`. A run directory means its `checkpoints/latest.aa`. `held-out` uses the validation list.
`test` uses the reserved test range. `N` requests N seeds starting at `eval_start` or up to N entries from
`eval_file`. `FILE` accepts a JSON list (or an object with a `seeds` list) or one seed per line.
`--settings` overrides `[settings.eval]`. The seed determines which value is sampled from a list, so every
player gets the same settings on the same seed. A checkpoint plays greedily with its EMA weights by default
(`greedy`, `use_ema`; `--no-ema` for the raw weights, `--sample` with `--temperature` to sample). In
multiplayer games (S3) the evaluated player sits in seat `seed % players` (rotating through the seats) or
`--seat N`, and `--opponent` (default the reference bot, else random) plays every other seat; `score` is
the evaluated seat's score, `score_s` every seat's, and the outcome scalars are the evaluated seat's. The
JSON summary (`--json -` prints it) gives games, wins, the win rate with its Wilson 95% interval (`ci95`),
the mean score with `score_ci95` and the `fair_share`, errors, mean steps and outcome scalars,
`by_settings` when settings vary, `by_seat` in multiplayer games, and the players; `games_detail` has
every row. Cost fields describe the evaluated player only. `parameters` counts scalar weights
(`null` for `random` and `reference`). Decision time includes frame preparation, hints, inference,
any search and action selection. `latency_ms` and `p95_ms` give the mean and nearest-rank 95th
percentile over `latency_samples` decisions. Both are `null` when the player made no decisions.
`latency_batch` is the largest inference batch used, or 1 for individual CPU predictions.
Each decision gets an equal share of its round's frame-read time and the full time of its
inference batch. A single legal move skips inference but still counts as a decision.
Small models can share a prediction for identical public inputs in one round. Each seed
keeps its own random draws and history. Use `elapsed_s` for total evaluation time
and `--envs 1` to measure serial CPU latency.

**Background evaluator** (E4, `eval/background.mojo`, adapted from AlphaDefect's evaluator). With
`background = true` training evaluates its versions in a separate child process at `background_nice`
added niceness. The evaluator runs at versions `every`, `2 every`, and so on. It skips a version
when busy, and skips versions already scored in `eval.jsonl` after resume. It plays greedily by default using
the EMA weights (`use_ema`) on the first `games` held-out seeds with `[settings.eval]`, in multiplayer
games against each of `opponents` (seat rotating with the seed). In the run directory: `eval.jsonl` (one
line per evaluation: the summary fields above against the first opponent, `version`, `env_steps` and
`train_elapsed_s` at that version (from `metrics.jsonl`), `time` and `eval_s`, `greedy`, `weights` (`ema`
or `raw`), `seeds` (first and last), `csv` (its per-seed files), in multiplayer games `opponent`,
`by_opponent` (the summary against every opponent, with `by_seat`, `gap` = fair share minus score, and
`in_training` = true for a scripted opponent the run also trains against), `exploitability` (the panel
opponent that leaves the player furthest below its fair share: `opponent` and `gap`, and the worst
opponent and seat: `seat` and `seat_gap`; a proxy that bounds exploitability from below by the best
response found in the panel), `forgetting` (per opponent, `drop` = the best score of an earlier
evaluation of this run minus this one, with `best` and `best_version`; `max` is the largest drop), and
`plateau`: the plateau status with this
evaluation included, `[loop]` L1), `eval/vNNNNNN[-opponent].csv` (per-seed results, E3), `best/` (the best
`best_keep` versions by mean score, then win rate, then the newer, as checkpoints `vNNNNNN.aa`; `best.aa`
is the top one and `index.json` the ranking; only evaluations on the same seeds, settings, opponent and
evaluation settings are ranked together), `eval_status.json` (what it is doing) and `eval_errors.txt`
(failures, which never stop training).

## `[plan]`: search players and teachers

Limits of the planners `rollout`, `beam` and `mcts` (`eval --player rollout`, planner teachers). They
search sampled worlds only and need the simulator's `sample_hidden` capability;
[planning.md](planning.md) explains each key, the hard step cap and what `worlds` means for `mcts`.

| Key | Type | Default | Meaning |
|---|---|---|---|
| `worlds` | int | `8` | Sampled worlds per decision (for every planner, `mcts` included). |
| `holdout_worlds` | int | `0` | Extra worlds on which a teacher label's chosen action is checked against a baseline; outside the search budget. |
| `depth` | int | `0` | Decisions played after the first action before an estimate replaces the rest; levels for `beam` (4 when 0). `0`: to the end of the game. |
| `sim_steps` | int | `0` | Hard cap on simulator steps per decision. `0`: none. |
| `seconds` | float | `0.0` | Time limit per decision. `0`: none. |
| `beam_width` | int | `4` | Lines kept per level by `beam`. |
| `c_puct` | float | `1.5` | Exploration constant of `mcts`. |
| `leaf` | string | `"rollout"` | `mcts` leaf evaluation: `"rollout"` or `"value"` (needs `heuristic_value`). |
| `proof_every` | int | `8` | Ask the simulator for a terminal proof every N rollout steps; `0`: never. |
| `diagnostic_true_deal` | bool | `false` | Search the true hidden state. Diagnostic only: such a planner cannot play or teach. |

## `[sprt]`: paired comparison (E2)

| Key | Type | Default | Meaning |
|---|---|---|---|
| `delta` | float | `0.03` | The difference in win rate (multiplayer: in mean score) the alternative hypothesis asks for. |
| `alpha` | float | `0.05` | False positive rate. |
| `beta` | float | `0.05` | False negative rate. |
| `batch` | int | `200` | Seeds per round between tests. |
| `max_games` | int | `2000` | Stop undecided after this many pairs (seeds). |

`./alphaarena compare CONFIG --a PLAYER --b PLAYER [--config-b OTHER.toml] [--set k=v] [--set-a k=v]
[--set-b k=v] [--seeds held-out|test|N|FILE] [--settings k=v ...] [--opponent P] [--seat N] [--out DIR]
[--max-steps N]` asks whether A is better than B (`eval/compare.mojo`, `eval/sprt.mojo`). With
`--seeds test` both configs must reserve the same test range. A player is a checkpoint
or run directory, `random`, `reference`, or a per-seed CSV from `alphaarena eval --csv` (recorded results;
the other side plays its seeds, settings and seats). A uses CONFIG with `--set` and `--set-a`, B uses
`--config-b` (default CONFIG) with `--set` and `--set-b`, each building its player from its own config, so
configs compare too: `--a RUN --b RUN --set-b 'hints.disable_groups=["previews"]'` is the same network with
and without a hint group. Both play the same held-out seeds with the same settings (CONFIG's), in
multiplayer games in the same seat (`seed % players`) against the same opponents (`--opponent`, default
the reference bot; loaded with CONFIG on each side's simulator). Seeds are played `batch` at a time, and
after every batch the test runs on all pairs so far; it stops at H1, H0, `max_games` pairs, or when the
seeds run out. Output (`--out`, default `runs/compare-<time>`): `a.csv`, `b.csv` (per seed, E3) and
`summary.json` (players, configs and the keys where they differ, the test after every batch, the verdict,
why it stopped, both sides' summaries).

The test (AlphaDefect's `tools/sprt.py`, generalized from wins to scores). Each seed gives a pair of scores
(a, b): single-player 1 for a win and 0 otherwise, multiplayer each side's score in its seat (1 win, 0 loss,
a share for a tie); an error scores 0. With x = sum of max(a - b, 0) and y = sum of max(b - a, 0) over the
n pairs (for wins: the seeds only A, or only B, won), the discordance d = max(0.1, (x + y) / n) and
q1 = min(0.95, 1/2 + `delta` / (2 d)), the log-likelihood ratio of H1 (A's mean is higher by `delta`)
against H0 (no difference) is LLR = x ln(2 q1) + y ln(2 (1 - q1)); H1 is accepted when
LLR >= ln((1 - `beta`) / `alpha`), H0 when LLR <= ln(`beta` / (1 - `alpha`)). d is estimated from the
games so far, as in AlphaDefect; fractional scores count in proportion, which is conservative. The report
also gives both sides' mean scores and wins, the mean difference with a 95% interval, q1, the LLR and the
bounds. H0 means "A is not better by `delta`": it is also where a clearly worse A ends.

## `[sweep]`: settings sweep (T5)

| Key | Type | Default | Meaning |
|---|---|---|---|
| `mode` | string | `"random"` | `grid` (every combination) or `random` (sample `trials` points). |
| `trials` | int | `8` | Short trainings for `random`. |
| `updates` | int | `30` | Updates per short training. |
| `time_limit_minutes` | float | `0.0` | Time limit per short training; `0` = none. |
| `eval_games` | int | `300` | Evaluation games to rank each trial. |
| `space` | table | `{}` | Dotted config key → a list of values, `{ log_uniform = [lo, hi] }` or `{ uniform = [lo, hi] }`. Quote the keys: `"train.lr" = [1e-4, 3e-4]`; a shaping weight is `"reward.shaping.0.weight"`. |

`./alphaarena sweep CONFIG [--mode grid|random] [--trials N] [--parallel N] [--out DIR] [--set k=v ...]`.
`grid` runs every combination of the value lists (ranges are refused); `random` draws `trials` points, uniformly (log-uniformly for `log_uniform`) and rounded to 3 significant digits, or to
integers for integer keys, seeded by `train.seed`. Each trial trains CONFIG with the command's `--set`
overrides and its point (`alphaarena train`, the background evaluator off) for
`updates` updates and/or `time_limit_minutes`, from the same `train.seed`; then `alphaarena eval` scores
its final checkpoint on the first `eval_games` held-out seeds (greedy, EMA weights; multiplayer: against
the first of `[eval] opponents`, seat rotating). Trials are ranked by mean score (single-player: the win
rate), then win rate. They run one at a time; `--parallel N` runs N together (each with its own actors).
Output (`--out`, default `runs/sweep-<time>`) includes `results.csv` (the ranked table with trial,
status, score and 95% interval, win rate, the swept keys, version reached, env steps, seconds), `sweep.json`
(everything, with each trial's last training metrics), `best.toml` (the winning config for the long run:
CONFIG's own keys with the `--set` overrides and the winner's values; comments are not kept) and
`trial_NNN/` (each trial's run directory with `eval.json`, `eval.csv` and, for parallel trials, `train.log`).

## `[league]`: ratings (S4)

| Key | Type | Default | Meaning |
|---|---|---|---|
| `games` | int | `30` | Games per table, rounded up to whole seat rotations (single-player: seeds each player plays). |
| `per_run` | int | `0` | Numbered checkpoints per run. Zero selects all, one selects the newest and larger values sample evenly across versions. |
| `anchor` | string | `"auto"` | The player rated 0: `auto` (the reference bot, else random play), `mean` (the ratings average 0) or a player's label. |
| `bootstrap` | int | `200` | Resamples of the games for the rating intervals; `0` = none. |
| `mixture_power` | float | `1.0` | Sharpness of the suggested opponent mixtures (below). `0` = equal weights. |

`./alphaarena league CONFIG --players P1 P2 ... [--games N] [--per-run N] [--anchor NAME] [--bootstrap N]
[--settings k=v ...] [--out DIR]` (`eval/league.mojo`). A player is `reference`, `random`, a checkpoint
(such as `RUN/checkpoints/v000100.aa`, so a league over a run's checkpoints shows progress after win rates
against fixed opponents saturate), a run directory (expanded using `per_run`), or a folder of numbered
checkpoints such as a run's `RUN/pool` (also expanded, labelled `RUN/pool/vN`). Multiplayer games: every table
of P players (P from `[settings.eval]`, which must be one seat count; every combination of different players,
or mixes when there are fewer players than seats) plays the first ceil(`games` / P) held-out seeds in each of
the P seat rotations. Single-player games: every player plays the first `games` held-out seeds and the
players on one seed are compared (a ranking by score on common seeds). Ratings are Elo fitted by maximum
likelihood (Bradley-Terry) over every pairwise outcome: in each game, each two seats of different players
give a win to the higher score or a draw (half a win each) when equal; one virtual draw between every two
players that met keeps the ratings finite. The intervals come from refitting on `bootstrap` resamples of the
games, which accounts for the outcomes of one game being correlated. Online Elo and TrueSkill update game by
game, so their results depend on the order of the games; for a fixed batch the joint fit is order-free and
uses every outcome. Output (`--out`, default `runs/league-<time>`): `league.json` (game, seats, tables,
games, errors, settings, the anchor, and per player its rating with the bootstrap interval),
`ratings.csv` (fitted ratings), `pairwise.csv` (head-to-head results), `seats.csv` (multiplayer: each
player's mean score in each seat) and
`games.csv` (every game: table, rotation, seed, settings, who sat where, every seat's score, steps,
error).

In multiplayer leagues `league.json` also has, per player, `by_seat` (games and mean score in each seat;
every table plays every rotation, so the seats are balanced) and `exploitability` (the opponent it scores
least against in pairwise results: `worst_opponent`, `score`, `games`; a proxy, the best response found
in the league). `forgetting` lists, for the newest checkpoint of each run, every league player against
which an earlier checkpoint of the same run scored higher (`earlier`, `opponent`, `earlier_score`,
`latest_score`, `drop`), and every earlier checkpoint that the newest scores below 0.5 against (then
`opponent` is that checkpoint and `earlier_score` is 0.5). With few games these are noisy; compare `drop`
with the rating intervals. `mixtures` gives, for each checkpoint as the candidate, a weight for every
player it met: (1 - pairwise score) ^ `mixture_power`, normalized, so the players it does worst against
weigh most. The heaviest checkpoints (their `spec`) are the candidates for `[selfplay] frozen_paths` of
its next run. Example: `uv run alphaarena league configs/toy_mp.toml --players runs/mix runs/mix/pool
reference random --set league.mixture_power=2`.

## `[teacher]`: teacher selection

These keys control teacher queries, ranking and label selection. [teachers.md](teachers.md) describes the
commands and the demonstration format.

| Key | Type | Default | Meaning |
|---|---|---|---|
| `information` | string | `"any"` | `"public"` skips privileged teachers and rejects demonstration files with privileged labels. |
| `games` | int | `100` | Paired validation games per teacher in `teacher-rank`. |
| `local_states` | int | `32` | Teacher disagreements branched from snapshots per teacher. |
| `min_gain` | float | `0.0` | Minimum worthwhile full-game gain. A teacher whose mean gain is at or below it is `weak`. |
| `max_query_ms` | float | `0.0` | Latency limit per query. `0` means no limit. |
| `budget_seconds` | float | `0.0` | Skip a teacher whose projected time for `label_budget` labels exceeds this. `0` means no limit. |
| `label_budget` | int | `256` | Labels on the student's own states for `teacher-select`, `teacher-collect --student` and the `selective` arm. |
| `candidate_games` | int | `16` | Training games the student plays to produce candidates. |
| `select` | string | `"uniform"` | Strategy: `uniform`, `uncertainty`, `margin`, `mistakes`, `corrections` or `critical`. |
| `temperature` | float | `1.0` | Softmax temperature for checkpoint and planner distributions. |
| `planner_rollouts` | int | `4` | Sampled worlds for a `planner` teacher without `:N`. |
| `planner_policy` | string | `"reference"` | Continuation policy inside sampled worlds: `reference` or `random`. |
| `seed` | int | `0` | Seed for planner world samples and label selection. |

## `[distill]`: behavior cloning and hybrid PPO

| Key | Type | Default | Meaning |
|---|---|---|---|
| `data` | array | `[]` | Demonstration files. Relative paths fall back to the config's directory. |
| `weight` | float | `0.0` | Imitation weight at update 0. `0` gives exactly plain PPO. A positive weight requires `data`. |
| `weight_final` | float | `0.0` | Weight after `decay_updates` updates. |
| `decay_updates` | int | `0` | Updates over which the weight decays linearly. `0` keeps it constant. |
| `labels_per_minibatch` | int | `64` | Demonstrations sampled into each PPO minibatch. |
| `targets` | string | `"soft"` | `soft` uses teacher distributions when present. `hard` uses one-hot labels. |
| `value_coef` | float | `0.0` | Weight of a value loss on teacher values. |
| `pretrain_epochs` | int | `0` | Epochs for `clone`. |
| `pretrain_minibatch` | int | `256` | Minibatch size for `clone`. |
| `pretrain_lr` | float | `0.0` | Learning rate for `clone`. `0` uses `train.lr`. |
| `seed` | int | `0` | Seed for imitation sampling and clone shuffling. |

## `[loop]`: improvement loop (L1–L5)

The commands `alphaarena plateau`, `report` and `trial` (`src/alphaarena/loop/`); docs/improvement-loop.md
says how an agent runs them end to end. Report scores and thresholds are in result units: 1 is a win minus a
loss (`reward.win - reward.loss`).

| Key | Type | Default | Meaning |
|---|---|---|---|
| `plateau_margin` | float | `0.01` | L1: a plateau is when the improvement over `plateau_window` updates is below this with 95% confidence (below). |
| `plateau_window` | int | `50` | L1: the window, in updates. |
| `plateau_stop` | bool | `false` | L1: stop training (stop reason `plateau`) when a plateau is detected; otherwise training only marks it. |
| `report_games` | int | `50` | L2: held-out games the mistake report plays. |
| `report_top` | int | `20` | L2: decisions listed in the report (each source's best `ceil(report_top / 4)` always among them). |
| `value_drop` | float | `0.25` | L2: flag a choice when the value estimate falls by more than this right after it (the TD error, so shaping rewards count). |
| `lookahead_margin` | float | `0.1` | L2: flag a choice when the lookahead values another legal action more than this above it. |
| `confident_win` | float | `0.7` | L2: flag games whose implied win chance reached this, then lost. |
| `report_rollouts` | int | `4` | L2: rollouts per branch of the reference-bot comparison when the play after the decision is random (sampled play or a random opponent); 1 otherwise. |
| `trial_updates` | int | `50` | L4: training updates per branch of a hint trial. |
| `log` | string | `"hints/decisions.jsonl"` | L4: the decision log, relative to the current directory; every decided trial appends one JSON record to it. `""` = no log. |

**Plateau** (L1, `./alphaarena plateau RUN_DIR [--json OUT] [--margin M] [--window W]`, `loop/plateau.mojo`). From the run's
`eval.jsonl`: d = the mean score of the evaluations in the last `plateau_window` updates minus that of the
window before, with a 95% interval from each evaluation's own interval. `plateau` when the whole interval is
below `plateau_margin`, `improving` when it is above, `unclear` when it contains the margin (too noisy to
tell), `insufficient` without evaluations in both windows. So a lucky or unlucky evaluation neither signals
a plateau nor hides one. The interval's half-width is about 1.96 sqrt(2 p (1 - p) / (games k)) for scores
near p with k evaluations of `games` games per window (0.044 for p = 0.5, 200 games, k = 5): a smaller
margin can only come out `unclear`, so set it with `[eval] games` and `every` in mind. Only evaluations on
the same games, seeds and opponent as the newest are compared. Each background evaluation records the
status with `plateau_margin` and `plateau_window` (`plateau` in its `eval.jsonl` line); with
`plateau_stop` training stops on it. The command prints the analysis as JSON: the status, `since` (the
version from which it has been a plateau) and the recent `history`.

**Mistake report** (L2, L3, `./alphaarena report CONFIG --checkpoint CKPT [--games N] [--top K] [--out DIR]
[--opponent reference|random|CKPT|self] [--follow N] [--rollouts K] [--device D]`). The checkpoint plays
`report_games` held-out games (multiplayer: one seat rotating with the seed against the reference bot by
default, or `--opponent self` for self-play) and every one of its decisions is recorded. Four sources flag
likely mistakes: `value_drop` (the TD error after the choice), `lookahead` (every legal action played from a
snapshot through `[hints.lookahead]`'s continuation and valued by the model's value of where it ends; needs
`snapshot_restore`), `confident_win` (the implied win chance reached `confident_win`, then the game was lost:
the decision where it turned), `reference_bot` (where the bot chooses differently, both choices are played to
the end from a snapshot, each continued by the model; needs `reference_bot` and `snapshot_restore`). An
item's score is the sum of its sources' scores. Each item has a readable replay: the state (the simulator's
`describe` text, and a rendering from the schema for any game), every legal action with the model's
probability and lookahead value, the action taken, the bot's choice and the next decisions. Output (default
`runs/report-vNNNNNN`): `report.json`, `report.md` (the same as text), `decisions.jsonl` (every decision).
Details: `src/alphaarena/loop/report.mojo`.

**Hint trial** (L4, L5, `./alphaarena trial CONFIG --checkpoint CKPT --name NAME (--set KEY=VALUE ... |
--config-with OTHER.toml) [--set-both KEY=VALUE ...] [--updates N] [--out DIR]`). `--set` / `--config-with`
is the proposal (a lookahead hint switched on, a hint group off or on, a new simulator or config); the
baseline is CONFIG. A proposal that changes no key is refused. Both branches train on from the checkpoint
for `trial_updates` updates with the same seeds and the background evaluator off, then the paired test of
`alphaarena compare` (E2) decides on the held-out seeds: `keep` (H1), `reject` (H0) or `undecided`. The
entry is appended to `log`; a kept proposal is written as `patch.toml` and marked as needing approval: no
config is ever edited. Output (default `runs/trials/<NAME>`): `trial.json`, `proposal/`, `baseline/`
(run directories), `compare/`, `entry.md` (the readable entry), `patch.toml`. Running the same command
again resumes it (a different trial in the same directory is refused). Details:
`src/alphaarena/loop/trial.mojo`.

## Diagnosing a slow GPU update

In each training run, inspect `metrics.jsonl` under `ppo_timing`. For GPU learners
`backward_thread_s` includes CPU loss construction and both host parts of backpropagation.
The following counters cover one PPO update, excluding the separate imitation pass.

| Field | Measurement |
|---|---|
| `gpu_optimizer` | Whether the device optimizer ran on this update |
| `optimizer_sync` | Seconds moving optimizer state at update boundaries, when enabled |
| `bf16`, `gpu_embeddings`, `gpu_value`, `gpu_loss` | Enabled device paths after schema and device selection |
| `device_batches` | Completed batches sent through backpropagation, including any splits of a minibatch |
| `input_tokens`, `trunk_rows` | Total rows before and after optional token grouping across completed device batches. Both counts include the step token on every PPO pass. |
| `loss_s` | Host loss or device-loss dispatch and statistics processing |
| `head_backward_s` | Host value head gradients and preparation of device inputs |
| `device_backward_s` | Total device backward calls including host dispatch and synchronization |
| `max_device_backward_s` | Longest such call in this update |
| `embed_backward_s` | Host embedding gradients |

Compare the longest call with the total before attributing a slowdown to every batch.
These measurements reuse existing phase boundaries. They cannot distinguish queue waits
from kernel execution. With `gpu_loss` the forward pass and loss are queued asynchronously.
On split minibatches the learner waits for loss statistics, queues backpropagation and
prepares the next batch on the CPU while the GPU finishes the previous one. The next
forward call waits before uploading new inputs, so `forward_thread_s` can include the
tail of the preceding backward pass. The final batch waits for all gradients before
the optimizer runs. The CPU portions honor
`train.learner_threads=1` on a GPU learner.
Older builds used at least two workers in that case, which can change rounding and
training trajectories. Run `bash tests/device_timing.sh` on a GPU to verify both paths.

To summarize completed updates across runs, use
`python3 -m benchmarks.speed.stalls runs/hour/hextrade runs/audit/hex-cpu`.
It reports median and maximum durations for available phases, the version of
each maximum, and the fraction of update time spent on the slowest update.
Coverage counts distinguish missing counters in older runs from zero time.
CPU worker-seconds are excluded from forward and backward wall-time comparisons.
Use `--first N` to compare the same number of completed updates from each run.
