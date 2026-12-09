"""The C library backend (protocol section 5.3) against a tiny C simulator compiled here (skipped without a C compiler).

The game: reach a target number exactly by adding 1, 2 or 3, then stop. Overshooting loses. Compiled with
-DPLAYERS=2 it is a two-seat game: seats take turns adding, whoever stops on the target wins, and whoever
stops short or overshoots loses.
"""
import ctypes
import shutil
import subprocess

import numpy as np
import pytest

from alphaarena.config import Config, SimulatorConfig
from alphaarena.frames import encode_frame, validate_row
from alphaarena.sim import CapabilityError, SimulatorError, make_sim, random_actions
from alphaarena.sim.backend import _c_bytes, c_schema_json
from alphaarena.sim.check import run_check

C_SOURCE = r'''
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#ifndef PLAYERS
#define PLAYERS 1
#endif
#if PLAYERS > 1
#define SCHEMA_PLAYERS ",\"players\":{\"min\":2,\"max\":2}"
#else
#define SCHEMA_PLAYERS ""
#endif

typedef struct { int32_t *count; int32_t *ids; float *fields; } aa_entity_buffers;
typedef struct { int32_t *to_play; const aa_entity_buffers *entities; int32_t *action_count, *action_type, *action_id,
                 *action_slots; float *action_fields; } aa_buffers;
typedef struct { int32_t value, target, done, status, to_play, winner; char err[128]; } game;
typedef struct { int32_t n; game *g; game *snaps; int32_t n_snaps, cap_snaps; char call_err[256]; } sim;

static const char *SCHEMA = "{\"protocol_version\":2,\"game\":\"c_count\",\"game_version\":\"1\"" SCHEMA_PLAYERS ","
  "\"capabilities\":[\"deterministic_seed\",\"snapshot_restore\",\"reference_bot\",\"describe\"],"
  "\"name_lists\":{\"amount\":[\"one\",\"two\",\"three\"]},"
  "\"entity_types\":[{\"name\":\"counter\",\"capacity\":1,\"fields\":[{\"name\":\"value\",\"kind\":\"float\"},"
  "{\"name\":\"target\",\"kind\":\"float\"}]}],"
  "\"action_fields\":[{\"name\":\"amount\",\"kind\":\"float\"}],"
  "\"action_types\":[{\"name\":\"add\",\"names\":\"amount\",\"slots\":[{\"name\":\"counter\",\"target\":\"counter\"}]},"
  "{\"name\":\"stop\",\"slots\":[]}],\"max_actions\":4,\"outcome\":{\"scalars\":[{\"name\":\"value\"}]}}";

static int64_t put(const char *s, int64_t len, char *out, int64_t cap) { if (len <= cap) memcpy(out, s, len); return len; }
int64_t aa_schema(char *out, int64_t cap) { return put(SCHEMA, strlen(SCHEMA), out, cap); }
void *aa_new(int32_t n, const char *opts) { (void)opts; sim *s = calloc(1, sizeof(sim)); s->n = n; s->g = calloc(n, sizeof(game)); return s; }
void aa_free(void *p) { sim *s = p; free(s->g); free(s->snaps); free(s); }
static int bad(sim *s, const char *msg, int32_t e) { snprintf(s->call_err, sizeof s->call_err, "%s %d", msg, e); return 1; }
#define CHECK_ID(e) if ((e) < 0 || (e) >= s->n) return bad(s, "env id out of range:", (e))

int32_t aa_reset_many(void *p, int32_t n, const int32_t *ids, const uint64_t *seeds, const char *settings) {
  sim *s = p; if (strcmp(settings, "{}") != 0) return bad(s, "no settings", 0);
  for (int i = 0; i < n; i++) { CHECK_ID(ids[i]); game *g = &s->g[ids[i]]; memset(g, 0, sizeof *g);
    g->target = 5 + (int32_t)(seeds[i] % 10); }
  return 0;
}
static void fail(game *g, const char *m) { g->done = 1; g->status = -1; snprintf(g->err, sizeof g->err, "%s", m); }
/* One player: stop on the target exactly to win; overshooting loses. Two players take turns: whoever stops on
   the target wins, whoever stops short of it or overshoots loses. */
int32_t aa_step_many(void *p, int32_t n, const int32_t *ids, const int32_t *acts, uint8_t *done, int8_t *status,
                     float *scores, float *scalars) {
  sim *s = p;
  for (int i = 0; i < n; i++) { CHECK_ID(ids[i]); }
  for (int i = 0; i < n; i++) {
    game *g = &s->g[ids[i]]; int32_t a = acts[i], me = g->to_play;
    if (g->done) fail(g, "step on a finished game");
    else if (a < 0 || a > 3) fail(g, "invalid action");
    else if (a == 3) { g->done = 1; g->winner = g->value == g->target ? me : (PLAYERS > 1 ? 1 - me : -1); }
    else { g->value += a + 1;
      if (g->value > g->target) { g->done = 1; g->winner = PLAYERS > 1 ? 1 - me : -1; }
      else g->to_play = (me + 1) % PLAYERS; }
    if (g->done) g->to_play = 0;
    done[i] = (uint8_t)g->done; status[i] = (int8_t)g->status;
    for (int k = 0; k < PLAYERS; k++) {
      int ended = g->done && g->status == 0;
      scores[i * PLAYERS + k] = ended && g->winner == k ? 1.0f : 0.0f;
      scalars[i * PLAYERS + k] = ended ? (float)g->value : 0.0f;
    }
  }
  return 0;
}
int32_t aa_encode_into(void *p, int32_t n, const int32_t *ids, const aa_buffers *b) {
  sim *s = p;
  for (int i = 0; i < n; i++) { CHECK_ID(ids[i]); }
  for (int i = 0; i < n; i++) {
    game *g = &s->g[ids[i]];
    b->to_play[i] = g->to_play;
    if (g->done) { b->entities[0].count[i] = 0; b->action_count[i] = 0; continue; }
    b->entities[0].count[i] = 1; b->entities[0].ids[i] = 0;
    b->entities[0].fields[i * 2] = (float)g->value; b->entities[0].fields[i * 2 + 1] = (float)g->target;
    b->action_count[i] = 4;
    for (int k = 0; k < 4; k++) {
      b->action_type[i * 4 + k] = k < 3 ? 0 : 1; b->action_id[i * 4 + k] = k < 3 ? k : 0;
      b->action_slots[i * 4 + k] = k < 3 ? 0 : -1; b->action_fields[i * 4 + k] = k < 3 ? (float)(k + 1) : 0.0f;
    }
  }
  return 0;
}
static void w32(uint8_t **o, uint32_t v) { memcpy(*o, &v, 4); *o += 4; }
static void wf(uint8_t **o, float v) { memcpy(*o, &v, 4); *o += 4; }
int64_t aa_encode_frames(void *p, int32_t n, const int32_t *ids, uint8_t *out, int64_t cap) {
  sim *s = p; int64_t need = 4;
  for (int i = 0; i < n; i++) { if (ids[i] < 0 || ids[i] >= s->n) { bad(s, "env id out of range:", ids[i]); return -1; }
    need += s->g[ids[i]].done ? 24 : 100; }
  if (need > cap) return need;
  uint8_t *o = out; w32(&o, (uint32_t)n);
  for (int i = 0; i < n; i++) {
    game *g = &s->g[ids[i]];
    if (g->done) { w32(&o, 0x32464141u); w32(&o, 24); w32(&o, 1); w32(&o, 0); w32(&o, 0); w32(&o, 0); continue; }
    w32(&o, 0x32464141u); w32(&o, 100); w32(&o, 1); w32(&o, 4); w32(&o, (uint32_t)g->to_play); w32(&o, 1);
    w32(&o, 0); wf(&o, (float)g->value); wf(&o, (float)g->target);
    for (int k = 0; k < 4; k++) w32(&o, k < 3 ? 0 : 1);
    for (int k = 0; k < 4; k++) w32(&o, k < 3 ? (uint32_t)k : 0);
    for (int k = 0; k < 4; k++) w32(&o, k < 3 ? 0 : (uint32_t)-1);
    for (int k = 0; k < 4; k++) wf(&o, k < 3 ? (float)(k + 1) : 0.0f);
  }
  return need;
}
int64_t aa_last_error(void *p, int32_t e, char *out, int64_t cap) {
  sim *s = p; const char *m = e < 0 ? s->call_err : (e < s->n ? s->g[e].err : "");
  return put(m, strlen(m), out, cap);
}
int32_t aa_snapshot_many(void *p, int32_t n, const int32_t *ids, uint64_t *h) {
  sim *s = p;
  for (int i = 0; i < n; i++) {
    CHECK_ID(ids[i]);
    if (s->n_snaps == s->cap_snaps) { s->cap_snaps = s->cap_snaps ? 2 * s->cap_snaps : 16;
      s->snaps = realloc(s->snaps, s->cap_snaps * sizeof(game)); }
    s->snaps[s->n_snaps] = s->g[ids[i]]; h[i] = (uint64_t)++s->n_snaps;
  }
  return 0;
}
int32_t aa_restore_many(void *p, int32_t n, const int32_t *ids, const uint64_t *h) {
  sim *s = p;
  for (int i = 0; i < n; i++) { CHECK_ID(ids[i]); if (h[i] < 1 || h[i] > (uint64_t)s->n_snaps) return bad(s, "bad handle", (int)h[i]);
    s->g[ids[i]] = s->snaps[h[i] - 1]; }
  return 0;
}
int32_t aa_release_many(void *p, int32_t n, const uint64_t *h) { (void)p; (void)n; (void)h; return 0; }
int32_t aa_reference_actions(void *p, int32_t n, const int32_t *ids, int32_t *out) {
  sim *s = p;
  for (int i = 0; i < n; i++) { CHECK_ID(ids[i]); game *g = &s->g[ids[i]]; int32_t left = g->target - g->value;
    out[i] = left <= 0 ? 3 : (left >= 3 ? 2 : left - 1); }
  return 0;
}
int64_t aa_describe(void *p, int32_t e, char *out, int64_t cap) {
  sim *s = p; char buf[128]; if (e < 0 || e >= s->n) { bad(s, "env id out of range:", e); return -1; }
  int len = snprintf(buf, sizeof buf, "value %d of target %d", s->g[e].value, s->g[e].target);
  return put(buf, len, out, cap);
}
'''


def _compile(tmp_path_factory, players: int) -> str:
    cc = shutil.which("cc") or shutil.which("gcc") or shutil.which("clang")
    if cc is None:
        pytest.skip("no C compiler")
    d = tmp_path_factory.mktemp("capi")
    src, lib = d / "c_count.c", d / f"libc_count{players}.so"
    src.write_text(C_SOURCE)
    r = subprocess.run([cc, "-O1", "-shared", "-fPIC", "-Wall", f"-DPLAYERS={players}", "-o", str(lib), str(src)],
                       capture_output=True, text=True)
    if r.returncode:
        pytest.skip(f"cannot compile the test library: {r.stderr[:500]}")
    return str(lib)


@pytest.fixture(scope="module")
def libpath(tmp_path_factory):
    return _compile(tmp_path_factory, 1)


@pytest.fixture(scope="module")
def libpath2(tmp_path_factory):
    return _compile(tmp_path_factory, 2)


def cfg(lib, **kw) -> Config:
    return Config(simulator=SimulatorConfig(kind="capi", library=lib, **kw))


def test_capi_check_passes(libpath):
    sim = make_sim(cfg(libpath), 8)
    try:
        assert sim.kind == "capi" and sim.schema.game == "c_count"
        s = run_check(sim, None, games=60, snapshot_tests=16)
        assert s["ok"], s["failures"]
        assert s["determinism"]["games"] == 60 and s["snapshot"]["tests"] > 0 and s["error_path"] == "ok"
        assert s["reference_bot"]["win_rate"] == 1.0
        assert s["random_play"]["json_parity_frames"] == 0               # no json_frames capability
    finally:
        sim.close()


def test_capi_calls(libpath):
    sim = make_sim(cfg(libpath), 4)
    try:
        sim.reset(sim.all_ids, [0, 1, 2, 3])
        bufs = sim.observe(sim.all_ids)
        assert bufs["counter.fields"][:4, 0, 1].tolist() == [5, 6, 7, 8]
        assert all(validate_row(sim.schema, bufs, r) == [] for r in range(4))
        # rows follow env_ids, into other buffers too
        from alphaarena.schema import allocate_buffers
        other = sim.observe([3, 0], allocate_buffers(sim.schema, 2))
        assert other["counter.fields"][:2, 0, 1].tolist() == [8, 5]
        assert other["to_play"][:2].tolist() == [0, 0]
        res = sim.step(sim.all_ids, [2, 2, 3, 9])
        assert res.done.tolist() == [False, False, True, True]
        assert res.status.tolist() == [0, 0, 0, -1] and res.scores.tolist() == [[0], [0], [0], [0]]
        assert res.scalars[:, 0, 0].tolist() == [0, 0, 0, 0]                       # env 2 stopped at value 0
        assert res.errors == [(3, "invalid action")]
        assert sim.last_error(0) is None
        h = sim.snapshot([0])
        sim.restore([2], h)
        assert sim.describe(2) == "value 3 of target 5"
        sim.release(h)
        res = sim.step([2], [1])                                 # 3 + 2 = 5: stop on the target next
        assert not res.done[0] and not res.scalars.any()
        res = sim.step([2], [3])
        assert res.win.tolist() == [True] and res.scores.tolist() == [[1]] and res.scalars[0, 0, 0] == 5
        assert sim.reference_actions([0, 1]).tolist() == [1, 2]
        with pytest.raises(CapabilityError):
            sim.encode_json([0])
        # call errors carry the library's message
        with pytest.raises(SimulatorError, match="no settings"):
            sim.backend.reset_many(np.array([0], np.int32), np.array([1], np.uint64), '{"x": 1}')
        with pytest.raises(SimulatorError, match="bad handle"):
            sim.restore([0], [999])
        # the retry-with-a-bigger-buffer path
        sim.backend._out = ctypes.create_string_buffer(8)
        raw = sim.encode_frames(sim.all_ids)
        assert len(raw) > 8 and len(sim.backend._out) == len(raw)
        assert _c_bytes(sim.backend.fns["aa_schema"], (), 16) == c_schema_json(libpath).encode()
    finally:
        sim.close()
        sim.close()


def test_capi_matches_served_copy(libpath, tmp_path):
    """The same library served by `alphaarena serve --stdio` gives the same frames and outcomes as in-process."""
    toml = tmp_path / "c_count.toml"
    toml.write_text(f'[simulator]\nkind = "capi"\nlibrary = "{libpath}"\n')
    a = make_sim(cfg(libpath), 6)
    b = make_sim(Config(simulator=SimulatorConfig(kind="pipe", command=[
        "{python}", "-m", "alphaarena", "serve", str(toml), "--stdio"])), 6)
    try:
        assert a.schema.hash == b.schema.hash
        rng = np.random.default_rng(0)
        for s in (a, b):
            s.reset(s.all_ids, range(6))
        ba, bb = a.observe(a.all_ids), b.observe(b.all_ids)
        for _ in range(12):
            assert [encode_frame(a.schema, ba, r) for r in range(6)] == [encode_frame(b.schema, bb, r) for r in range(6)]
            acts = random_actions(ba, 6, rng)
            ra, ba = a.step_observe(a.all_ids, acts)
            rb, bb = b.step_observe(b.all_ids, acts)
            assert np.array_equal(ra.status, rb.status) and np.array_equal(ra.scores, rb.scores)
            assert np.array_equal(ra.scalars, rb.scalars) and ra.errors == rb.errors
        h = b.snapshot([0, 1])
        b.restore([2, 3], h)
        b.release(h)
        assert b.describe(2) == b.describe(0) and b.reference_actions([0]).shape == (1,)
    finally:
        a.close()
        b.close()


def test_capi_two_seats(libpath2, tmp_path):
    """The two-seat build: to_play alternates, the winner's score is 1, and the served copy matches."""
    sim = make_sim(cfg(libpath2), 4)
    try:
        assert sim.schema.multiplayer and sim.max_players == 2 and sim.players.tolist() == [0] * 4
        sim.reset(sim.all_ids, [0, 1, 2, 3])                     # targets 5, 6, 7, 8
        assert sim.players.tolist() == [2] * 4
        assert sim.observe(sim.all_ids)["to_play"][:4].tolist() == [0] * 4
        res, b = sim.step_observe(sim.all_ids, [2, 2, 2, 2])     # seat 0 adds 3
        assert b["to_play"][:4].tolist() == [1] * 4 and not res.done.any() and not res.scores.any()
        res = sim.step(sim.all_ids, [2, 3, 0, 1])                # seat 1 overshoots, stops short, adds 1, adds 2
        assert res.done.tolist() == [True, True, False, False]
        assert res.scores[:2].tolist() == [[1, 0], [1, 0]] and not res.scores[2:].any()
        assert sim.observe([2])["to_play"][0] == 0
        sim.step([2], [2])                                       # seat 0 reaches the target, 7
        res = sim.step([2], [3])                                 # seat 1 stops on it and wins
        assert res.scores.tolist() == [[0, 1]] and res.scalars[0, :, 0].tolist() == [7, 7]
        assert sim.observe([2])["to_play"][0] == 0
        s = run_check(sim, None, games=40, snapshot_tests=8, reference_games=20)
        assert s["ok"], s["failures"]
        assert set(s["reference_bot"]) == {"self_play", "vs_random"}
    finally:
        sim.close()
    toml = tmp_path / "c_count2.toml"
    toml.write_text(f'[simulator]\nkind = "capi"\nlibrary = "{libpath2}"\n')
    a = make_sim(cfg(libpath2), 6)
    b = make_sim(Config(simulator=SimulatorConfig(kind="pipe", command=[
        "{python}", "-m", "alphaarena", "serve", str(toml), "--stdio"])), 6)
    try:
        rng = np.random.default_rng(1)
        for x in (a, b):
            x.reset(x.all_ids, range(6))
        ba, bb = a.observe(a.all_ids), b.observe(b.all_ids)
        for _ in range(10):
            assert [encode_frame(a.schema, ba, r) for r in range(6)] == [encode_frame(b.schema, bb, r) for r in range(6)]
            acts = random_actions(ba, 6, rng)
            ra, ba = a.step_observe(a.all_ids, acts)
            rb, bb = b.step_observe(b.all_ids, acts)
            assert np.array_equal(ra.scores, rb.scores) and np.array_equal(ra.scalars, rb.scalars)
            if ra.done.any():
                d = np.flatnonzero(ra.done)
                for x in (a, b):
                    x.reset(d, d + 50)
                ba, bb = a.observe(a.all_ids), b.observe(b.all_ids)
    finally:
        a.close()
        b.close()
