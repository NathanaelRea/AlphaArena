# AlphaArena simulator protocol, version 1

This document defines what a simulator must provide so AlphaArena can train on it (PRD requirements P1–P8).
A simulator describes its game once, in a **schema** (section 2). After that, every decision point is a
**frame** (section 3): entities of each type as columns of numbers, and the legal actions as index arrays
that point at entities. The same calls are offered three ways: in-process (section 5), out of process over
a socket or pipes (section 6), and with JSON frames for debugging (section 7).

The reference implementations are `src/alphaarena/schema.mojo` (validation, hash) and
`src/alphaarena/frames.mojo` (binary and JSON codecs, frame validation) on AlphaArena's side, and the Rust
crate `crates/aa-sim` on the simulator's side. The example game in `games/deckbuilder/` is a complete
simulator and the template for writing a new one.

## 1. Model of a game

- One **game** is one run from `reset` to a final result. AlphaArena runs many games side by side in one
  simulator instance, addressed by **env id** `0 .. n_envs-1`.
- The game is turn-based. At each decision point the simulator offers a list of legal actions;
  AlphaArena picks one by its index in that list.
- Chance events (shuffles, enemy choices) happen inside the simulator. Information the player should not
  see may still be sent in fields marked `privileged`; AlphaArena feeds those only to the value estimate.
- **Settings** are rule-changing choices fixed at reset, such as character or difficulty. One agent plays
  every setting; the simulator should echo the active settings as fields so the agent sees them.
- **Multiplayer games** (P8) have several **seats**, numbered `0 .. n_players-1`. Turns are strictly
  sequential: every decision point belongs to one seat, `to_play`, and only that seat acts. Moves that
  involve other players (answering a trade offer, discarding cards) are their own decision points, asked
  of each seat in turn. One network plays every seat, so:
  - each frame is encoded from **the acting seat's perspective**: what that seat cannot see is left out or
    sent only in `privileged` fields (the value estimate may use it, the policy never does);
  - other seats appear **relative to the acting seat**: by convention a field such as `seat` holds
    `0` for the acting seat, `1` for the next seat in turn order, and so on;
  - at the end each seat gets a **score** (1 for a win, 0 for a loss, shared for a tie) and its own
    outcome scalars. In a cooperative game with shared scoring, every seat receives the same win or loss.

  A single-player game is the case of one seat: `to_play` is always 0 and there is one score.

## 2. Schema (P1)

At connect time the simulator returns its schema as one UTF-8 JSON object. AlphaArena validates it
(`validate_schema`) and computes its **hash**: sha256 of the canonical JSON (keys sorted, no whitespace,
UTF-8, any top-level `"hash"` key removed). The hash identifies the schema in run records and checkpoints.

### 2.1 Top level

| Key | Type | Meaning |
|---|---|---|
| `protocol_version` | int | Must be `1`. |
| `game`, `game_version` | string | Names for records and reports. |
| `capabilities` | list of string | Optional features, section 2.6. |
| `name_lists` | object: name → list of string | Vocabularies. An id is an index into a list. Strings are unique within a list. |
| `entity_types` | list | Section 2.2. Order matters: it is the order of arrays in frames. |
| `action_fields` | list of field | Numbers attached to every action (section 2.3), such as a damage preview. Same for every action type; actions leave irrelevant ones at 0. |
| `action_types` | list | Section 2.4. An action's `type` is its index in this list. |
| `max_actions` | int | Upper bound on the number of legal actions in any frame. |
| `outcome` | `{"scalars": [{"name": ...}]}` | Named numbers reported for each seat at the end of a game (P6). Optional `scoring` is `"split"` by default or `"shared"` for cooperative play. |
| `settings` | list | Section 2.5. |
| `players` | `{"min": int, "max": int}` | Seats per game (P8). Optional; without it the game is single-player (`min = max = 1`). `P` below means `max`. |

All names (`entity_types`, fields, slots, action types, name lists, scalars, settings) match `[a-z][a-z0-9_]*`.
The entity type name `actions` is reserved.

### 2.2 Entity types

```json
{"name": "card", "capacity": 64, "names": "card", "fields": [ ...fields... ]}
```

- `capacity`: the most entities of this type a frame may hold.
- `names` (optional): the name list each entity's **id** indexes into (which card this is). Without it, ids are 0.
- `fields`: the entity's numbers. Every field value travels as a float32.

### 2.3 Fields

```json
{"name": "hp", "kind": "float", "norm": {"kind": "scale", "scale": 100}, "hint_group": "previews",
 "privileged": false, "description": "current hit points"}
```

| `kind` | Value | Extra keys |
|---|---|---|
| `float` | any finite number | `norm` (default `symlog`) |
| `bool` | `0` or `1` | — |
| `cat` | integer in `[0, size)` | `size`, or `names` (a name list; size is its length) |
| `ref` | index of an entity of type `target` in the same frame, or `-1` | `target` |

- `norm` is the default input transform; the game config may override it. Kinds: `none`, `scale`
  (divide by `scale`), `log1p` (`sign(x)·log1p(|x|/scale)`), `symlog` (same as `log1p`, default `scale` 1).
- `privileged: true` marks hidden information (such as the order of the draw pile). Only the value head sees it.
- `hint_group` tags a field that exists to help the model (H1). The config can switch whole groups off for
  comparisons; a switched-off field is removed from the model's inputs.
- A `ref` field links an entity to another (a status effect to the creature that has it). The model uses
  it to pass information between the two.

### 2.4 Action types

```json
{"name": "play_card", "names": null,
 "slots": [{"name": "card", "target": "card"},
           {"name": "target", "target": "enemy", "optional": true}]}
```

- Each **slot** points at one entity of type `target`, by its index within that type in the same frame.
  An `optional` slot may be `-1`.
- `names` (optional): a name list for the action's **id**, for actions that are not about an entity
  (such as an event option). Without it, ids are 0.
- `S` = the largest number of slots of any action type. Every action carries `S` slot values; slots past
  its type's own count are `-1`.

### 2.5 Settings

```json
{"name": "ascension", "kind": "int", "min": 0, "max": 10, "default": 0}
{"name": "character", "kind": "cat", "values": ["ironclad", "silent"], "default": "ironclad"}
```

`kind` is `int`, `float` or `cat`. Reset takes a JSON object of setting values (missing ones take their
default). Settings are not model inputs by themselves: the simulator must also expose them as fields.

The setting name `players` is reserved for the number of seats. A multiplayer game whose `players.min`
is less than `players.max` must declare it, as an `int` with the same `min` and `max`. A game with a
fixed seat count may leave it out; AlphaArena then accepts `players` equal to that count in a config and
does not pass it to the simulator. Setting defaults must lie within `min` and `max`, and within `values`
for categorical settings:

```json
"players": {"min": 3, "max": 4},
"settings": [{"name": "players", "kind": "int", "min": 3, "max": 4, "default": 4}]
```

### 2.6 Capabilities

| Capability | Promise | What it enables |
|---|---|---|
| `deterministic_seed` | Same seed, settings and actions give identical frames and outcomes. | The replay check in `alphaarena check`, paired evaluation. |
| `snapshot_restore` | `snapshot_many` / `restore_many` / `release_many` work (section 5.2). A snapshot includes the RNG state. | Lookahead hints (H2), lookahead mistakes (L2). |
| `reference_bot` | `reference_actions` returns a scripted bot's choice. | Baseline player, mistake report (L2). |
| `json_frames` | `encode_json` works (section 7). | JSON debug mode (P5). |
| `describe` | `describe` returns a human-readable text of the game state. | Readable replays (L3). |
| `sample_hidden` | `sample_many` replaces what the seat to play cannot see with another possibility (section 5.4). | Planning without the real hidden state (`docs/planning.md`). |
| `state_key` | `state_keys` returns a 64-bit key of the full game state. | Loop detection and merging of equal states in search. |
| `observation_key` | `observation_keys` returns a 64-bit key of what the seat to play knows. | Information-set search (`mcts`). |
| `terminal_proof` | `proof_many` reports a result that is already certain. | Early stops in search. |
| `heuristic_value` | `heuristic_values` estimates each seat's result. | Depth-limited search (`beam`, value leaves). |

The last five are the **planning capabilities**. All are optional and independent: a simulator that
declares none of them trains, evaluates and serves exactly as before, and AlphaArena never calls a
function whose capability is not declared.

## 3. Frames (P2)

A frame is one decision point. Conceptually:

- `to_play`: the seat that acts at this decision point (always 0 in single-player games)
- for each entity type `t` (schema order): `count_t`, `ids_t: int32[count_t]`, `fields_t: float32[count_t, F_t]`
- `n_actions`, `action_type: int32[n]`, `action_id: int32[n]`, `action_slots: int32[n, S]`,
  `action_fields: float32[n, G]`

A frame for a game that is not over has at least one action and is encoded from `to_play`'s perspective.
A game that is over has an **empty frame**: every count is 0 and `to_play` is 0.

### 3.1 Binary layout

Little-endian. Every element is 4 bytes, so every array starts at a 4-byte boundary and can be read in
place without copying.

```
u32 magic           0x31464141 (the bytes "AAF1")
u32 byte_length     whole frame including this header; a multiple of 4
u32 n_entity_types  must equal len(schema.entity_types)
u32 n_actions
u32 to_play         acting seat, 0 .. P-1
u32 count[n_entity_types]
for each entity type t, in schema order:
    i32 ids[count_t]
    f32 fields[count_t * F_t]          row-major
i32 action_type[n_actions]
i32 action_id[n_actions]
i32 action_slots[n_actions * S]        row-major
f32 action_fields[n_actions * G]       row-major
```

A **frame batch** is `u32 n_frames` followed by that many frames back to back.

### 3.2 Validity

`validate_frame` (`frames.mojo`) checks all of these; simulators must hold them:

- `0 <= to_play < P` (0 when the game is over).
- `0 <= count_t <= capacity_t`; `1 <= n_actions <= max_actions` unless the game is over.
- Ids are within their name list (or 0 without one). Fields are finite; `bool` is 0/1; `cat` is an integer
  in `[0, size)`; `ref` is an integer in `[-1, count_target)`.
- `action_type` is a valid index. Each slot is in `[0, count_target)`, or `-1` if optional or unused.

### 3.3 Worked example

A tiny duel with three entity types (`player`, `card`, `enemy`) and two action types:

```json
{"protocol_version": 1, "game": "tiny_duel", "game_version": "1.0",
 "capabilities": ["deterministic_seed", "snapshot_restore", "json_frames"],
 "name_lists": {"card": ["strike", "defend", "bash"], "monster": ["slime", "cultist"]},
 "settings": [{"name": "difficulty", "kind": "int", "min": 0, "max": 3, "default": 0}],
 "entity_types": [
   {"name": "player", "capacity": 1, "fields": [
     {"name": "hp", "kind": "float", "norm": {"kind": "scale", "scale": 50}},
     {"name": "energy", "kind": "float", "norm": "none"},
     {"name": "difficulty", "kind": "cat", "size": 4}]},
   {"name": "card", "capacity": 10, "names": "card", "fields": [
     {"name": "cost", "kind": "float", "norm": "none"},
     {"name": "zone", "kind": "cat", "size": 3, "description": "0 hand, 1 draw pile, 2 discard"}]},
   {"name": "enemy", "capacity": 3, "names": "monster", "fields": [
     {"name": "hp", "kind": "float", "norm": {"kind": "scale", "scale": 50}},
     {"name": "intent_damage", "kind": "float"}]}],
 "action_fields": [{"name": "damage_dealt", "kind": "float", "hint_group": "previews"}],
 "action_types": [
   {"name": "end_turn", "slots": []},
   {"name": "play_card", "slots": [{"name": "card", "target": "card"},
                                  {"name": "target", "target": "enemy", "optional": true}]}],
 "max_actions": 8,
 "outcome": {"scalars": [{"name": "turns"}]}}
```

Its hash is `db10604124f04a0de9d0837a2c4d3774b84be67be916ace8b75dfb04fd78ddaf`. Here `S = 2`, `G = 1`
and, without a `players` key, `P = 1`.

The player has 42 HP and 3 energy, holds a Strike (cost 1) and a Bash (cost 2), and faces a Cultist with
18 HP that intends to hit for 6. The legal actions are: Strike the Cultist, Bash the Cultist, end the turn.
As JSON (section 7):

```json
{"to_play": 0,
 "entities": {
   "player": {"ids": [0], "fields": [[42.0, 3.0, 0.0]]},
   "card":   {"ids": [0, 2], "fields": [[1.0, 0.0], [2.0, 0.0]]},
   "enemy":  {"ids": [1], "fields": [[18.0, 6.0]]}},
 "actions": [
   {"type": "play_card", "id": 0, "slots": [0, 0], "fields": [6.0]},
   {"type": "play_card", "id": 0, "slots": [1, 0], "fields": [8.0]},
   {"type": "end_turn",  "id": 0, "slots": [-1, -1], "fields": [0.0]}]}
```

The same frame in binary, 144 bytes (offsets in hex, 4-byte words as stored):

```
0000: 41414631 90000000 03000000 03000000   magic "AAF1", length 144, 3 entity types, 3 actions
0010: 00000000                              to_play 0
0014:          01000000 02000000 01000000   counts: 1 player, 2 cards, 1 enemy
0020: 00000000                              player ids [0]
0024:          00002842 00004040 00000000   player fields [42.0, 3.0, 0.0]
0030: 00000000 02000000                     card ids [0, 2]
0038:                   0000803f 00000000   card fields [[1.0, 0.0], [2.0, 0.0]]
0040: 00000040 00000000
0048:                   01000000            enemy ids [1]
004c:                            00009041   enemy fields [[18.0, 6.0]]
0050: 0000c040
0054:          01000000 01000000 00000000   action_type [1, 1, 0]
0060: 00000000 00000000 00000000            action_id [0, 0, 0]
006c:                            00000000   action_slots [[0, 0], [1, 0], [-1, -1]]
0070: 00000000 01000000 00000000 ffffffff
0080: ffffffff
0084:          0000c040 00000041 00000000   action_fields [[6.0], [8.0], [0.0]]
```

### 3.4 Multiplayer frames

A three-seat trading game might declare a `seat` entity type, one entity per seat, numbered relative to
the acting seat, with public counts and hidden contents:

```json
{"name": "seat", "capacity": 4, "fields": [
  {"name": "rel", "kind": "cat", "size": 4, "description": "0 = the acting seat, 1 = next in turn order, ..."},
  {"name": "points", "kind": "float", "norm": "none"},
  {"name": "cards_in_hand", "kind": "float", "norm": "none"},
  {"name": "grain", "kind": "float", "norm": "none", "privileged": true,
   "description": "exact for the acting seat's own row; for other seats only the value head sees it"}]}
```

When seat 2 is to play, the frame has `"to_play": 2`, and its first `seat` entity (`rel` 0) is seat 2's
own row, with the true `grain` count. Another seat's `grain` is privileged, so the policy never sees it.
A field that only the owner may see and that the policy needs, such as the acting seat's own hand, is best
sent as entities that only appear in the owner's frames (cards held by the acting seat), not as a
privileged field.

## 4. Frame buffers

The C interface can also write frames straight into arrays the caller allocated (`aa_encode_into`, section
5.3), one **row** per env in the call (row `i` belongs to `env_ids[i]`). For `n` rows the arrays are:

| Array | Type | Shape |
|---|---|---|
| `to_play` | int32 | `[n]` |
| `{type}.count` | int32 | `[n]` |
| `{type}.ids` | int32 | `[n, capacity_t]` |
| `{type}.fields` | float32 | `[n, capacity_t, F_t]` |
| `actions.count` | int32 | `[n]` |
| `actions.type` | int32 | `[n, max_actions]` |
| `actions.id` | int32 | `[n, max_actions]` |
| `actions.slots` | int32 | `[n, max_actions, S]` |
| `actions.fields` | float32 | `[n, max_actions, G]` |

All arrays are C-contiguous. The simulator writes counts and the first `count` entries of each row;
entries past `count` are left as they were and are never read. Buffers may hold more rows than the call
uses; the call writes rows `0 .. len(env_ids)-1`. AlphaArena itself reads binary frames
(`aa_encode_frames`), so a simulator does not need `aa_encode_into` to be used by it; `aa-sim` exports it
for every Rust game.

## 5. In-process API (P3)

The preferred way to run a simulator: a shared library loaded into AlphaArena's process through a plain C
interface (section 5.3). AlphaArena loads it with `[simulator] kind = "capi"` and `library = "<path>.so"`.

### 5.1 The calls

Every call is batched over env ids; in the C interface (section 5.3) each takes the simulator handle and
the arrays' length `n`:

| Call | Inputs | Outputs |
|---|---|---|
| `new` | `n_envs`, options (simulator-specific JSON object) | a simulator instance |
| `schema` | — | the schema JSON |
| `reset_many` | `env_ids: int32[n]`, `seeds: uint64[n]`, settings (JSON object) | — |
| `step_many` | `env_ids: int32[n]`, `actions: int32[n]` | `done: uint8[n]`, `status: int8[n]`, `scores: float32[n, P]`, `scalars: float32[n, P, K]` |
| `encode_frames` | `env_ids: int32[n]` | a binary frame batch (section 3.1) |
| `encode_into` | `env_ids: int32[n]`, buffers (section 4) | rows written in place |
| `last_error` | one env id (or `-1` for the last call error) | text, empty for none |
| `encode_json` (`json_frames`) | `env_ids: int32[n]` | a JSON list of frames (section 7) |
| `snapshot_many` (`snapshot_restore`) | `env_ids: int32[n]` | `handles: uint64[n]` |
| `restore_many` (`snapshot_restore`) | `env_ids: int32[n]`, `handles: uint64[n]` | — |
| `release_many` (`snapshot_restore`) | `handles: uint64[n]` | — |
| `reference_actions` (`reference_bot`) | `env_ids: int32[n]` | `actions: int32[n]` |
| `describe` (`describe`) | one env id | text |
| `sample_many` (`sample_hidden`) | `env_ids: int32[n]`, `seeds: uint64[n]` | `sampled: uint8[n]` |
| `state_keys` (`state_key`) | `env_ids: int32[n]` | `keys: uint64[n]` |
| `observation_keys` (`observation_key`) | `env_ids: int32[n]` | `keys: uint64[n]` |
| `proof_many` (`terminal_proof`) | `env_ids: int32[n]` | `proven: uint8[n]`, `scores: float32[n, P]` |
| `heuristic_values` (`heuristic_value`) | `env_ids: int32[n]` | `values: float32[n, P]` |

Outputs are written into arrays the caller passes. Batched calls may run games in parallel.

### 5.2 Semantics

- **reset_many** starts a new game in each env with its seed and the given settings (JSON object; missing
  settings take their defaults; an unknown setting is a call error).
- **step_many** applies `actions[i]` (an index into the env's current action list, chosen by the seat
  that is to play) to `env_ids[i]` and advances the game to its next decision point. It writes `done[i]`
  (1 if the game is now over), `status[i]`, `scores[i, :]` and `scalars[i, :, :]`. In multiplayer games
  the next decision point may belong to another seat; the simulator plays no seat by itself.
- **Outcome (P6, P8).** When a game ends normally, `status` is `0`, `scores[i, s]` is seat `s`'s result
  (`1` win, `0` loss, a share for a tie: two winners of four get `0.5` each) and `scalars[i, s, :]` are
  seat `s`'s outcome scalars in schema order. A single-player game writes its win or loss to
  `scores[i, 0]`. Seats past the game's player count, and every value while the game runs, are 0.
  With the default `"split"` scoring, winners share 1 equally. A game may end with no winner
  (every score 0), for example at a turn limit. With `"outcome": {"scoring": "shared", "scalars": []}`,
  every active seat must get **1** on a team win or **0** on a team loss. Unequal or fractional team
  scores are invalid. The trainer checks four games on the training stream before learning and checks
  each subsequent terminal outcome. Competitive fair-share gaps and ratings are undefined in this
  mode. Use `league --tables FILE` to compare partner lineups and seat rotations.
- **status** is `-1` for an error (below), otherwise `0`.
- **Errors (P7).** A game-level failure (an exception inside the rules, an invalid action index, a frame
  that would exceed a capacity, stepping a finished game) must not raise across the boundary. The
  simulator ends that game with `done = 1, status = -1`, keeps a message for `last_error(env_id)`, and keeps
  serving the other envs. AlphaArena discards the whole game from training and counts the error.
  Raising is for misuse of the call itself (wrong dtype, unknown env id).
- **encode_into / encode_frames / encode_json** describe each env's current decision point. A finished
  game has an empty frame.
- **Snapshots.** `snapshot_many` saves each env's full game state, RNG included, and writes a nonzero
  handle. `restore_many` puts a saved state into any env of the same simulator instance (not only the one
  it came from); a handle can be restored any number of times until `release_many`. After a restore, the
  same actions produce the same frames and outcomes as after the snapshot. Handles from one instance mean
  nothing to another.
- **reference_actions** writes the scripted bot's choice (an action index) for each env, for the seat
  that is to play, and `-1` for a finished game. In multiplayer games AlphaArena also uses it to fill
  opponent seats.
- **Determinism.** With `deterministic_seed`, two envs (or two instances) reset with the same seed and
  settings and given the same actions produce byte-identical frames and identical outcomes.

### 5.3 C interface

For simulators that are a plain shared library (`.so`), loaded with `dlopen`. Every function returns
`0` on success unless stated; on a call error it returns nonzero and `aa_last_error(sim, -1, ...)` holds
the message. Strings are UTF-8. Functions that return text or bytes into a caller buffer return the full
length needed (negative on a call error); if it exceeds `cap`, nothing is written and the caller retries
with a larger buffer.

```c
typedef struct { int32_t *count; int32_t *ids; float *fields; } aa_entity_buffers;   /* one per entity type */
typedef struct {
    int32_t *to_play;                       /* [n] */
    const aa_entity_buffers *entities;      /* array, one per entity type in schema order */
    int32_t *action_count, *action_type, *action_id, *action_slots;
    float   *action_fields;
} aa_buffers;                               /* rows are packed with the strides of section 4 */

int64_t aa_schema(char *out, int64_t cap);
void   *aa_new(int32_t n_envs, const char *options_json);       /* NULL on failure */
void    aa_free(void *sim);
int32_t aa_reset_many(void *sim, int32_t n, const int32_t *env_ids, const uint64_t *seeds, const char *settings_json);
int32_t aa_step_many(void *sim, int32_t n, const int32_t *env_ids, const int32_t *actions,
                     uint8_t *done, int8_t *status, float *scores /* [n*P] */, float *scalars /* [n*P*K] */);
int32_t aa_encode_into(void *sim, int32_t n, const int32_t *env_ids, const aa_buffers *buffers);
int64_t aa_encode_frames(void *sim, int32_t n, const int32_t *env_ids, uint8_t *out, int64_t cap);
int64_t aa_encode_json(void *sim, int32_t n, const int32_t *env_ids, char *out, int64_t cap);
int64_t aa_last_error(void *sim, int32_t env_id, char *out, int64_t cap);   /* 0 = no error */
int32_t aa_snapshot_many(void *sim, int32_t n, const int32_t *env_ids, uint64_t *handles);
int32_t aa_restore_many(void *sim, int32_t n, const int32_t *env_ids, const uint64_t *handles);
int32_t aa_release_many(void *sim, int32_t n, const uint64_t *handles);
int32_t aa_reference_actions(void *sim, int32_t n, const int32_t *env_ids, int32_t *out);
int64_t aa_describe(void *sim, int32_t env_id, char *out, int64_t cap);
/* planning capabilities, section 5.4 */
int32_t aa_sample_many(void *sim, int32_t n, const int32_t *env_ids, const uint64_t *seeds, uint8_t *sampled);
int32_t aa_state_keys(void *sim, int32_t n, const int32_t *env_ids, uint64_t *keys);
int32_t aa_observation_keys(void *sim, int32_t n, const int32_t *env_ids, uint64_t *keys);
int32_t aa_proof_many(void *sim, int32_t n, const int32_t *env_ids, uint8_t *proven, float *scores /* [n*P] */);
int32_t aa_heuristic_values(void *sim, int32_t n, const int32_t *env_ids, float *values /* [n*P] */);
```

Optional functions may be absent from the library when the capability is not declared. `aa_encode_into`
is optional for AlphaArena (section 4). A Rust game gets all of these from one line,
`aa_sim::export_c_abi!(MyGame);` (`crates/aa-sim/README.md`).

### 5.4 Planning calls

Five optional calls let a planner search a game without ever seeing what the acting player cannot see.
Each belongs to one capability (section 2.6). Calling one that the schema does not declare is a call
error, on every transport; AlphaArena checks the schema first and does not make the call.

- **sample_many** (`sample_hidden`). For each env, replaces everything the **seat to play** cannot see
  with another possibility that agrees with everything that seat has seen so far, and writes
  `sampled[i] = 1`. Rules:
  - *Visibility.* The view is the seat to play's, the same seat the frame is encoded for. What that seat
    knows stays as it is: its own cards, public cards and history, and anything it was shown earlier
    (cards it peeked at, a hand it can count from public payments). After the call the frame is
    byte-identical to the frame before it; only the hidden part and the future differ.
  - *Seeds.* The sampled world is a function of the seat's knowledge and `seeds[i]` only. The real
    hidden state and the game's own RNG must not influence it: two games that look the same to the seat
    and get the same seed become the same world, even when their real hidden states differ. Future
    chance (shuffles, dice) is reseeded from the seed as well, so the real future is not replayed.
  - *Declining.* When the simulator cannot sample this state, it writes `sampled[i] = 0` and leaves the
    env exactly as it was. A finished game always declines. A caller that gets 0 has **no** sampled
    world: it must not plan on the env as if it were one, because the env still holds the real hidden
    state. AlphaArena's planners abstain (`docs/planning.md` section 1).
  - *After sampling* the env is an ordinary game: it steps, encodes, snapshots and restores as usual.
  - *Snapshots.* A snapshot taken before the call still holds the real game. Planners snapshot, sample,
    search, and restore; the real game continues unchanged.
- **state_keys** (`state_key`). A 64-bit key of the full game state, hidden parts included (and,
  if the simulator likes, its RNG state: two states are equal when every continuation gives the same
  frames and outcomes). Equal states give equal keys within one simulator build; different keys mean different states. A
  finished game has key 0. Used to notice loops and repeated states. Not a secret-free value: it must
  not be shown to a policy.
- **observation_keys** (`observation_key`). A 64-bit key of what the seat to play knows: the same
  information as its frame plus what it remembers. Two states that seat cannot tell apart give the same
  key, so `sample_many` never changes it. A finished game has key 0. Used to share statistics between
  worlds in information-set search.
- **proof_many** (`terminal_proof`). `proven[i] = 1` when the final result is already certain, and then
  `scores[i, :]` holds it in the format of `step_many`. "Certain" means certain in every world the seat
  to play considers possible: a proof must not use hidden information. `proven[i] = 0` means **unknown**,
  not "not lost"; a simulator may always answer 0. A proof is a claim about the result of the game, not
  a statement that the game is over: the env stays running.
- **heuristic_values** (`heuristic_value`). An estimate in `[0, 1]` of each seat's final score, from
  what the seat to play knows. Cheap (no search). Values for seats past the player count are 0.

Compatibility. The calls were added without a protocol version change: an older simulator simply does not
list the capabilities, an older AlphaArena ignores capabilities it does not know. In a shared library the
five functions may be missing when their capability is not declared; over sockets and pipes an
undeclared opcode gets an error response. `alphaarena.plan.conformance.check_planning` (for any loaded
simulator) and the conformance tests (`crates/aa-sim/tests/planning.rs`, `tests/sim_planning.mojo`)
check a simulator's promises: sampled
frames equal the original, the same seed gives the same world for different real hidden states, a
declined sample changes nothing, snapshots restore the real game, and keys behave as described. The
Rust crate enforces part of this at run time: if a game's sampled state shows the seat to play a
different frame, `aa-sim` discards it and reports the sample as declined.

## 6. Out-of-process API (P4)

For simulators that cannot be loaded in-process (such as a .NET engine). The same calls travel as
messages over a **Unix domain socket** (the simulator listens on a path, AlphaArena connects) or over
**pipes** (AlphaArena starts the simulator command and talks on its stdin/stdout; the simulator must
write nothing else to stdout). One connection is one simulator instance. Every call is batched: one
message steps N games.

### 6.1 Messages

Little-endian. A request is `u32 length` (of everything after it), `u32 opcode`, payload.
A response is `u32 length`, `u32 status` (`0` ok, otherwise an error with a UTF-8 message as payload),
payload. Requests are answered in order. Payload layouts below keep arrays 4-byte aligned (the 8-byte
`u64` arrays start after an even number of 4-byte words, counting from the opcode).

| Op | Name | Request payload | Response payload |
|---|---|---|---|
| 1 | SCHEMA | — | UTF-8 schema JSON |
| 2 | NEW | `u32 n_envs`, UTF-8 options JSON | — |
| 3 | RESET | `u32 n`, `u64 seeds[n]`, `i32 env_ids[n]`, UTF-8 settings JSON | — |
| 4 | STEP | `u32 n`, `i32 env_ids[n]`, `i32 actions[n]` | `i32 done[n]`, `i32 status[n]`, `f32 scores[n*P]`, `f32 scalars[n*P*K]` |
| 5 | ENCODE | `u32 n`, `i32 env_ids[n]` | frame batch |
| 6 | STEP_ENCODE | as STEP | STEP response followed by a frame batch for the same envs |
| 7 | SNAPSHOT | `u32 n`, `i32 env_ids[n]` | `u32 n`, `u64 handles[n]` |
| 8 | RESTORE | `u32 n`, `u64 handles[n]`, `i32 env_ids[n]` | — |
| 9 | RELEASE | `u32 n`, `u64 handles[n]` | — |
| 10 | REFERENCE | `u32 n`, `i32 env_ids[n]` | `i32 actions[n]` |
| 11 | LAST_ERROR | `i32 env_id` | UTF-8 (empty = no error) |
| 12 | DESCRIBE | `i32 env_id` | UTF-8 |
| 13 | ENCODE_JSON | `u32 n`, `i32 env_ids[n]` | UTF-8 JSON list of frames |
| 14 | CLOSE | — | — (then the simulator closes the connection) |
| 15 | SAMPLE | `u32 n`, `u64 seeds[n]`, `i32 env_ids[n]` | `i32 sampled[n]` |
| 16 | STATE_KEYS | `u32 n`, `i32 env_ids[n]` | `u32 n`, `u64 keys[n]` |
| 17 | OBSERVATION_KEYS | `u32 n`, `i32 env_ids[n]` | `u32 n`, `u64 keys[n]` |
| 18 | PROOF | `u32 n`, `i32 env_ids[n]` | `i32 proven[n]`, `f32 scores[n*P]` |
| 19 | HEURISTIC | `u32 n`, `i32 env_ids[n]` | `f32 values[n*P]` |

The `u64` arrays in SNAPSHOT responses and RESTORE / RELEASE requests start right after `u32 n`, 8 bytes
from the start of the opcode or status word, so they are 8-byte aligned relative to it. NEW must come before any call that uses envs.
Game-level errors follow section 5.2 (they show up in the per-game `status` array, not as an error
response status). Opcodes 15 to 19 are the planning calls of section 5.4; a simulator that does not
declare the capability answers them with an error status, and AlphaArena does not send them.

`alphaarena serve CONFIG (--socket PATH | --stdio) [--once]` wraps any simulator AlphaArena can load as
a server (with `--stdio` it moves its own standard output to standard error so only messages reach
stdout), and every example game has a native server binary (`target/release/<game>-server`, built by
`aa_sim::server::main`) as a template for simulators in other languages. AlphaArena's own client sends
one env per request.

## 7. JSON frames (P5)

The same calls with frames as JSON, for tests, debugging and writing a new simulator. A frame:

```json
{"to_play": int,
 "entities": {"<type>": {"ids": [int, ...], "fields": [[float, ...], ...]}, ...},
 "actions": [{"type": "<action type name>", "id": int, "slots": [int x S], "fields": [float x G]}, ...]}
```

Entity types with no entities may be left out; a missing `to_play` means 0. `encode_json` returns a JSON list of frames, one per env.
Floats must round-trip exactly to float32 (shortest round-trip formatting does this). `frame_from_json`
(`frames.mojo`) decodes a JSON frame; for a correct simulator it gives exactly the frame the binary encoder
gives.
In JSON debug mode (`[simulator] frames = "json"` in the config) AlphaArena reads every frame through
`encode_json`, which is slower but lets a simulator author start without the binary encoder.

## 8. Checking a simulator

- `alphaarena schema CONFIG [--json OUT] [--raw OUT]`: load and validate the schema, print a summary with
  its hash (`--raw` writes the schema itself).
- `alphaarena check CONFIG [--games N] [--envs N] [--max-steps N] [--snapshot-tests N] [--seed N]
  [--json OUT]`: play games with random legal actions (settings from `[settings.train]`) and check every
  frame with `validate_frame`; with `json_frames`, compare JSON and binary frames; with
  `deterministic_seed`, replay each game and compare; with `snapshot_restore`, check that restoring
  reproduces the same continuation; with `describe`, check that it returns text; check that scores and
  scalars are well formed, that an invalid action ends only its own game with status `-1` and a message,
  and with `reference_bot`, play up to 100 more games with the bot. The exit code is 1 when anything
  failed.
- `alphaarena bench CONFIG [--envs N] [--seconds S] [--seed N] [--hints] [--json OUT]`: random play,
  microseconds per step split into simulator and driver time.

## 9. Versioning

`protocol_version` changes only for incompatible changes to this document, once it is released.
Adding entity types, fields, names, action types or settings to a game is not a protocol change: it
changes the schema hash, and checkpoints adapt by matching names (PRD M3, M4).
