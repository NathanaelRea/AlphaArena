"""Automated test suite for optimizer/discovery.py covering Issues #3, #12, and #23.

Pure Python 3.11+ standard library (`unittest`). Run with:
    python3 -m unittest tests/test_discovery.py -v
"""

from __future__ import annotations

import json
import os
import sqlite3
import sys
import tempfile
import unittest
from pathlib import Path

from optimizer import discovery

REPO_ROOT = Path(__file__).resolve().parent.parent

# A minimal v1 binary pipe simulator WITHOUT reference_bot, snapshot_restore,
# deterministic_seed, json_frames, describe, privileged fields, or outcome scalars.
MINIMAL_PIPE_SIM_CODE = r'''
import json
import random
import struct
import sys

SCHEMA = {
    "protocol_version": 1,
    "game": "minimal_grid",
    "game_version": "0.1",
    "capabilities": [],
    "name_lists": {},
    "settings": [],
    "entity_types": [
        {
            "name": "agent",
            "capacity": 1,
            "fields": [
                {"name": "pos", "kind": "float", "norm": "none"},
                {"name": "steps", "kind": "float", "norm": "none"},
            ],
        }
    ],
    "action_fields": [],
    "action_types": [
        {"name": "stay", "slots": []},
        {"name": "advance", "slots": []},
    ],
    "max_actions": 2,
    "outcome": {"scalars": []},
}

STOCHASTIC = "--stochastic" in sys.argv
MAGIC = 0x31464141


def read_exact(n):
    buf = bytearray()
    while len(buf) < n:
        chunk = sys.stdin.buffer.read(n - len(buf))
        if not chunk:
            return None
        buf.extend(chunk)
    return bytes(buf)


def send(status, payload=b""):
    sys.stdout.buffer.write(struct.pack("<II", 4 + len(payload), status))
    if payload:
        sys.stdout.buffer.write(payload)
    sys.stdout.buffer.flush()


def encode_frame(env):
    if env["done"]:
        # Empty frame: 5 header words + 1 entity count word = 24 bytes
        return struct.pack("<6I", MAGIC, 24, 1, 0, 0, 0)
    # 1 entity ("agent"): 1 id + 2 float fields
    # 2 actions: 2 types + 2 ids + 0 slots + 0 action_fields
    # Total words = 5 + 1 + (1 + 2) + (2 + 2) = 13 words = 52 bytes
    return struct.pack(
        "<5I I i 2f 2i 2i",
        MAGIC,
        52,
        1,
        2,
        0,
        1,
        0,
        float(env["pos"]),
        float(env["steps"]),
        0,
        1,
        0,
        0,
    )


def main():
    envs = {}
    while True:
        hdr = read_exact(8)
        if hdr is None:
            return
        size, op = struct.unpack("<II", hdr)
        payload = read_exact(size - 4) if size > 4 else b""
        if op == 1:  # SCHEMA
            send(0, json.dumps(SCHEMA).encode("utf-8"))
        elif op == 2:  # NEW
            (n_envs,) = struct.unpack_from("<I", payload, 0)
            envs = {i: {"pos": 0, "steps": 0, "done": True, "err": ""} for i in range(n_envs)}
            send(0)
        elif op == 3:  # RESET
            (n,) = struct.unpack_from("<I", payload, 0)
            seeds = struct.unpack_from(f"<{n}Q", payload, 4)
            ids = struct.unpack_from(f"<{n}i", payload, 4 + 8 * n)
            for eid, s in zip(ids, seeds):
                start_pos = random.randrange(3) if STOCHASTIC else int(s % 3)
                envs[eid] = {"pos": start_pos, "steps": 0, "done": False, "err": ""}
            send(0)
        elif op in (4, 6):  # STEP / STEP_ENCODE
            (n,) = struct.unpack_from("<I", payload, 0)
            ids = struct.unpack_from(f"<{n}i", payload, 4)
            actions = struct.unpack_from(f"<{n}i", payload, 4 + 4 * n)
            dones, statuses, scores = [], [], []
            for eid, act in zip(ids, actions):
                env = envs[eid]
                if env["done"] or act not in (0, 1):
                    env["done"] = True
                    env["err"] = "illegal action"
                    dones.append(1)
                    statuses.append(-1)
                    scores.append(0.0)
                    continue
                if act == 1:
                    env["pos"] += 1
                # Note: when act == 0, pos stays the same; steps stays 0 while pos==0 to test repetition!
                if env["pos"] > 0:
                    env["steps"] += 1
                if env["pos"] >= 4:
                    env["done"] = True
                    dones.append(1)
                    statuses.append(0)
                    scores.append(1.0)
                elif env["steps"] >= 6:
                    env["done"] = True
                    dones.append(1)
                    statuses.append(0)
                    scores.append(0.0)
                else:
                    dones.append(0)
                    statuses.append(0)
                    scores.append(0.0)
            resp = (
                struct.pack(f"<{n}i", *dones)
                + struct.pack(f"<{n}i", *statuses)
                + struct.pack(f"<{n}f", *scores)
            )
            if op == 6:
                resp += struct.pack("<I", n) + b"".join(encode_frame(envs[eid]) for eid in ids)
            send(0, resp)
        elif op == 5:  # ENCODE
            (n,) = struct.unpack_from("<I", payload, 0)
            ids = struct.unpack_from(f"<{n}i", payload, 4)
            resp = struct.pack("<I", n) + b"".join(encode_frame(envs[eid]) for eid in ids)
            send(0, resp)
        elif op == 11:  # LAST_ERROR
            (eid,) = struct.unpack_from("<i", payload, 0)
            msg = envs.get(eid, {}).get("err", "") if eid >= 0 else ""
            send(0, msg.encode("utf-8"))
        elif op == 14:  # CLOSE
            send(0)
            return
        else:
            send(1, f"unsupported opcode {op}".encode("utf-8"))


if __name__ == "__main__":
    main()
'''


def _synthetic_profile(
    game: str = "synth_game",
    *,
    game_version: str = "1",
    multiplayer: bool = False,
    players_max: int = 1,
    mean_steps: float = 30.0,
    mean_actions: float = 6.0,
    mean_entities: float = 10.0,
    frame_bytes: float = 250.0,
    win_rate: float = 0.2,
    reward_sparsity: float = 0.9,
    repetition_rate: float = 0.02,
    has_privileged: bool = False,
    forbid_private: bool = False,
    reference_bot: bool = True,
    snapshot_restore: bool = True,
    lookahead_configured: bool = True,
    has_repeat_count: bool = False,
    has_memory: bool = False,
    has_dead_pos: bool = False,
    disabled_groups: list[str] | None = None,
    ref_win_rate: float | None = 0.65,
) -> dict:
    return {
        "profile_version": 1,
        "game": game,
        "game_version": game_version,
        "protocol_version": 1,
        "schema_hash": f"hash_{game}_{game_version}",
        "capabilities": {
            "deterministic_seed": True,
            "snapshot_restore": snapshot_restore,
            "reference_bot": reference_bot,
            "json_frames": True,
            "describe": True,
            "declared": [
                c
                for c, ok in (
                    ("deterministic_seed", True),
                    ("snapshot_restore", snapshot_restore),
                    ("reference_bot", reference_bot),
                    ("json_frames", True),
                    ("describe", True),
                )
                if ok
            ],
            "missing": [
                c
                for c, ok in (("snapshot_restore", snapshot_restore), ("reference_bot", reference_bot))
                if not ok
            ],
            "hint_groups": list(disabled_groups or []),
            "disabled_hint_groups": list(disabled_groups or []),
            "lookahead_configured": lookahead_configured,
            "lookahead_enabled": False,
            "lookahead_forbids_private_state": forbid_private,
            "has_repeat_count_field": has_repeat_count,
            "has_memory_setting": has_memory,
            "has_dead_position_setting": has_dead_pos,
        },
        "multiplayer": {
            "is_multiplayer": multiplayer,
            "players": {"min": 2 if multiplayer else 1, "max": players_max},
            "fair_share": round(1.0 / max(1, players_max), 6),
        },
        "hidden_information": {
            "has_privileged_fields": has_privileged,
            "privileged_fields": ["deck.top"] if has_privileged else [],
            "forbid_private_state": forbid_private,
            "multiplayer_perspective": multiplayer,
            "status": "declared_privileged" if has_privileged else "not_declared_unverified",
        },
        "episode_lengths": {"count": 20, "mean": mean_steps},
        "action_counts": {"count": 500, "mean": mean_actions, "forced_action_rate": 0.05},
        "observation_sizes": {
            "frame_bytes": {"mean": frame_bytes},
            "entity_count": {"mean": mean_entities},
        },
        "rewards": {
            "win_rate": win_rate,
            "reward_sparsity": reward_sparsity,
            "reference_win_rate": ref_win_rate if reference_bot else None,
        },
        "repetition": {
            "repeated_observation_rate": repetition_rate,
            "forced_repetition_rate": 0.0,
            "escapable_repetition_rate": 1.0,
        },
        "progress": {
            "available": True,
            "active_signals": ["scalar:progress"],
        },
        "reference_play": {"available": reference_bot},
        "throughput": {"steps_per_second": 50000.0, "source": "alphaarena_bench"},
        "snapshot_cost": {"available": snapshot_restore, "roundtrip_us": {"mean": 25.0}} if snapshot_restore else {"available": False},
    }


class TestIssue3GameProfile(unittest.TestCase):
    """Issue #3: Profile game dynamics and available simulator capabilities."""

    def test_profile_single_player_toy(self) -> None:
        cfg = discovery.load_config(REPO_ROOT / "configs" / "toy.toml")
        prof = discovery.profile(cfg, seed=100000, steps=240, bench_seconds=0.1)

        self.assertEqual(prof["game"], "toy_duel")
        self.assertEqual(prof["protocol_version"], 1)
        self.assertFalse(prof["multiplayer"]["is_multiplayer"])
        self.assertEqual(prof["multiplayer"]["players"], {"min": 1, "max": 1})

        # Explicit capabilities
        caps = prof["capabilities"]
        for cap in ("deterministic_seed", "snapshot_restore", "reference_bot", "json_frames", "describe"):
            self.assertTrue(caps[cap], f"expected capability {cap}")
        self.assertEqual(caps["missing"], [])

        # Hidden info & randomness reported explicitly
        self.assertIn("status", prof["hidden_information"])
        self.assertIn("caveat", prof["hidden_information"])
        self.assertTrue(prof["randomness"]["deterministic_seed_declared"])
        self.assertTrue(prof["randomness"]["replay_deterministic"])
        self.assertEqual(prof["randomness"]["classification"], "deterministic_seeded")

        # Distributions with uncertainty
        self.assertGreater(prof["episode_lengths"]["count"], 0)
        self.assertGreater(prof["episode_lengths"]["mean"], 1.0)
        self.assertEqual(len(prof["episode_lengths"]["ci95"]), 2)
        self.assertGreater(prof["action_counts"]["mean"], 1.0)
        self.assertGreater(prof["observation_sizes"]["frame_bytes"]["mean"], 20.0)
        self.assertGreater(prof["observation_sizes"]["entity_count"]["mean"], 1.0)

        # Rewards, reference play, throughput, snapshot cost
        self.assertIsNotNone(prof["rewards"]["win_rate"])
        self.assertEqual(len(prof["rewards"]["win_rate_ci95"]), 2)
        self.assertTrue(prof["reference_play"]["available"])
        self.assertGreater(prof["throughput"]["steps_per_second"], 0.0)
        self.assertTrue(prof["snapshot_cost"]["available"])
        self.assertGreater(prof["snapshot_cost"]["roundtrip_us"]["mean"], 0.0)
        self.assertTrue(prof["reserved_test_seeds_excluded"]["verified"])

    def test_profile_multiplayer_toy_mp(self) -> None:
        cfg = discovery.load_config(REPO_ROOT / "configs" / "toy_mp.toml")
        prof = discovery.profile(cfg, seed=100000, steps=600, bench_seconds=0.1)

        self.assertEqual(prof["game"], "toy_market")
        self.assertTrue(prof["multiplayer"]["is_multiplayer"])
        self.assertEqual(prof["multiplayer"]["players"], {"min": 2, "max": 4})
        self.assertGreaterEqual(len(prof["multiplayer"]["observed_seats"]), 2)
        self.assertTrue(prof["hidden_information"]["multiplayer_perspective"])
        self.assertTrue(prof["reference_play"]["available"])
        self.assertIn("vs_random", prof["reference_play"])
        self.assertTrue(prof["snapshot_cost"]["available"])

    def test_profile_minimal_pipe_simulator_without_reference_or_snapshots(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            sim_script = Path(tmp) / "minimal_sim.py"
            sim_script.write_text(MINIMAL_PIPE_SIM_CODE, encoding="utf-8")

            # Deterministic minimal simulator
            cfg = {
                "simulator": {
                    "kind": "pipe",
                    "command": [sys.executable, str(sim_script)],
                },
                "eval": {"max_steps": 30},
            }
            prof = discovery.profile(cfg, seed=100, steps=120, include_bench=False)

            self.assertEqual(prof["game"], "minimal_grid")
            self.assertFalse(prof["multiplayer"]["is_multiplayer"])
            self.assertFalse(prof["capabilities"]["reference_bot"])
            self.assertFalse(prof["capabilities"]["snapshot_restore"])
            self.assertFalse(prof["capabilities"]["deterministic_seed"])
            self.assertFalse(prof["capabilities"]["json_frames"])
            self.assertFalse(prof["capabilities"]["describe"])

            # Explicit unavailable sections & missing signals
            self.assertFalse(prof["reference_play"]["available"])
            self.assertFalse(prof["snapshot_cost"]["available"])
            for sig in (
                "reference_play",
                "snapshot_cost",
                "deterministic_seed",
                "describe",
                "json_frames",
                "outcome_scalars",
                "hidden_information_verification",
            ):
                self.assertIn(sig, prof["missing_signals"])
            self.assertEqual(prof["hidden_information"]["status"], "not_declared_unverified")
            self.assertGreater(prof["episode_lengths"]["count"], 0)
            self.assertEqual(prof["observation_sizes"]["frame_bytes"]["mean"], 52.0)
            # Repetition observed because staying at pos=0 keeps frame identical
            self.assertGreaterEqual(prof["repetition"]["repeated_observation_rate"], 0.0)
            self.assertEqual(prof["throughput"]["source"], "protocol_probe")
            self.assertGreater(prof["throughput"]["steps_per_second"], 0.0)

            # Stochastic variant without deterministic_seed
            stoch_cfg = {
                "simulator": {
                    "kind": "pipe",
                    "command": [sys.executable, str(sim_script), "--stochastic"],
                },
                "eval": {"max_steps": 30},
            }
            prof_stoch = discovery.profile(stoch_cfg, seed=100, steps=80, include_bench=False)
            self.assertFalse(prof_stoch["randomness"]["deterministic_seed_declared"])
            self.assertIn(
                prof_stoch["randomness"]["classification"],
                ("stochastic_unseeded", "observed_deterministic_undeclared"),
            )

    def test_profile_rejects_reserved_test_seeds(self) -> None:
        cfg = discovery.load_config(REPO_ROOT / "configs" / "toy.toml")
        # configs/toy.toml reserves [90000, 92400)
        with self.assertRaises(ValueError):
            discovery.profile(cfg, seed=90050, steps=50, include_bench=False)

    def test_profile_validates_steps(self) -> None:
        cfg = discovery.load_config(REPO_ROOT / "configs" / "toy.toml")
        with self.assertRaises(ValueError):
            discovery.profile(cfg, seed=100000, steps=0)

    def test_profile_deterministic_repeatability(self) -> None:
        cfg = discovery.load_config(REPO_ROOT / "configs" / "toy.toml")
        p1 = discovery.profile(cfg, seed=100000, steps=160, include_bench=False)
        p2 = discovery.profile(cfg, seed=100000, steps=160, include_bench=False)
        self.assertEqual(p1["schema_hash"], p2["schema_hash"])
        self.assertEqual(p1["episode_lengths"], p2["episode_lengths"])
        self.assertEqual(p1["action_counts"], p2["action_counts"])
        self.assertEqual(p1["rewards"], p2["rewards"])
        self.assertEqual(p1["repetition"], p2["repetition"])

    def test_profile_capi_deckbuilder(self) -> None:
        cfg = discovery.load_config(REPO_ROOT / "configs" / "deckbuilder.toml")
        prof = discovery.profile(cfg, seed=100000, steps=200, bench_seconds=0.1)
        self.assertEqual(prof["game"], "deckbuilder")
        self.assertFalse(prof["multiplayer"]["is_multiplayer"])
        self.assertTrue(prof["capabilities"]["snapshot_restore"])
        self.assertTrue(prof["capabilities"]["reference_bot"])
        self.assertGreater(prof["throughput"]["steps_per_second"], 0.0)
        self.assertTrue(prof["snapshot_cost"]["available"])


class TestIssue12DiagnosisAndProposals(unittest.TestCase):
    """Issue #12: Turn plateau and mistake reports into ranked experiment proposals."""

    def setUp(self) -> None:
        self.cfg = discovery.load_config(REPO_ROOT / "configs" / "toy.toml")
        self.prof = _synthetic_profile("toy_duel", ref_win_rate=0.70, win_rate=0.18)

    def test_proposes_longer_training_while_improving(self) -> None:
        report = {
            "plateau": {
                "status": "improving",
                "version": 20,
                "improvement": 0.14,
                "improvement_ci95": [0.08, 0.20],
                "evaluations": 6,
                "recent": {"mean": 0.52},
            },
            "metrics": [
                {"version": 20, "explained_variance": 0.65, "entropy": 0.7, "fresh_steps": 2048, "stale_steps": 0, "clip_frac": 0.08}
            ],
        }
        diag = discovery.diagnose(self.cfg, self.prof, report)
        self.assertEqual(diag["plateau_status"], "improving")
        self.assertEqual(diag["covered_dimensions"]["learning_progress"], "improving")

        props = discovery.proposals(self.cfg, self.prof, report)
        self.assertGreater(len(props), 0)
        self.assertEqual(props[0]["strategy"], "continue_training")
        self.assertIn("train.total_updates", props[0]["overrides"])
        self.assertGreater(props[0]["overrides"]["train.total_updates"], 20)
        self.assertIn("expected_cost", props[0])
        self.assertIsNotNone(props[0]["expected_cost"]["estimated_wall_seconds"])

    def test_proposes_alternatives_on_plateau_and_distinguishes_diagnosis_vs_hypothesis(self) -> None:
        report = {
            "plateau": {
                "status": "plateau",
                "version": 40,
                "since": 25,
                "improvement": 0.002,
                "improvement_ci95": [-0.02, 0.024],
                "evaluations": 8,
                "recent": {"mean": 0.35},
            },
            "metrics": [
                {
                    "version": 40,
                    "explained_variance": 0.15,
                    "loss_v": 0.42,
                    "entropy": 0.03,
                    "fresh_steps": 1600,
                    "stale_steps": 448,
                    "lag_mean": 1.1,
                    "clip_frac": 0.34,
                    "approx_kl": 0.06,
                }
            ],
            "mistake_report": {
                "games": {"count": 50, "decisions": 400, "wins": 17, "errors": 0},
                "sources": {
                    "value_drop": {"available": True, "flagged": 35},
                    "confident_win": {"available": True, "flagged": 10},
                    "reference_bot": {"available": True, "flagged": 40},
                    "lookahead": {"available": True, "flagged": 25},
                },
                "items": [
                    {"source": "reference_bot", "reference_regret": 0.5},
                    {"source": "lookahead", "lookahead_gap": 0.4},
                ],
            },
        }
        diag = discovery.diagnose(self.cfg, self.prof, report)
        # All 8 dimensions covered
        expected_dims = {
            "learning_progress",
            "value_calibration",
            "entropy",
            "reward_sparsity",
            "stale_samples",
            "repeated_observations",
            "teacher_disagreement",
            "missing_historical_context",
        }
        self.assertEqual(set(diag["covered_dimensions"].keys()), expected_dims)
        self.assertGreater(len(diag["diagnoses"]), 0)
        self.assertGreater(len(diag["hypotheses"]), 0)
        self.assertTrue(all(f["classification"] == "diagnosis" for f in diag["diagnoses"]))
        self.assertTrue(all(f["classification"] == "hypothesis" for f in diag["hypotheses"]))

        props = discovery.proposals(self.cfg, self.prof, report)
        strategies = [p["strategy"] for p in props]
        self.assertNotEqual(strategies[0], "continue_training")
        self.assertIn("stabilize_ppo_staleness", strategies)
        self.assertIn("entropy_schedule", strategies)
        self.assertIn("tune_value_calibration", strategies)
        for p in props:
            self.assertIn("strategy", p)
            self.assertIn("overrides", p)
            self.assertIn("reason", p)
            self.assertIn("expected_cost", p)
            self.assertIsInstance(p["overrides"], dict)
            for k in p["overrides"]:
                self.assertIn(".", k)  # dotted config keys

    def test_misleading_signal_repeated_positions_without_escape(self) -> None:
        prof_mem = _synthetic_profile(
            "solitaire",
            has_repeat_count=True,
            has_memory=True,
            has_dead_pos=True,
            forbid_private=True,
            disabled_groups=["history"],
        )
        report = {
            "plateau": {"status": "plateau", "version": 100, "evaluations": 10, "recent": {"mean": 0.17}},
            "repetition": {
                "repeated_observation_rate": 0.48,
                "escape_action_available": False,
                "escapable_repetition_rate": 0.02,
                "forced_repetition_rate": 0.98,
                "dead_position_rate": 0.85,
            },
        }
        diag = discovery.diagnose(self.cfg, prof_mem, report)
        self.assertTrue(diag["misleading_signals"]["repeated_positions_without_escape"])
        self.assertEqual(diag["covered_dimensions"]["repeated_observations"], "misleading_inescapable_repetition")

        props = discovery.proposals(self.cfg, prof_mem, report)
        strategies = [p["strategy"] for p in props]
        self.assertIn("upstream_credit_assignment_for_dead_ends", strategies)
        self.assertNotIn("break_escapable_repetition", strategies)
        # Must NOT emit lookahead when forbid_private_state is True
        self.assertNotIn("enable_lookahead_hints", strategies)
        # Must NOT emit eval.repeat_penalty as primary fix for inescapable dead positions
        for p in props:
            self.assertNotIn("eval.repeat_penalty", p["overrides"])

    def test_actionable_repeated_positions_propose_memory_and_repeat_penalty(self) -> None:
        prof_mem = _synthetic_profile(
            "solitaire",
            has_repeat_count=True,
            has_memory=True,
            disabled_groups=["history"],
        )
        report = {
            "plateau": {"status": "plateau", "version": 100, "evaluations": 10, "recent": {"mean": 0.25}},
            "repetition": {
                "repeated_observation_rate": 0.35,
                "escape_action_available": True,
                "escapable_repetition_rate": 0.90,
                "forced_repetition_rate": 0.10,
            },
        }
        diag = discovery.diagnose(self.cfg, prof_mem, report)
        self.assertFalse(diag["misleading_signals"]["repeated_positions_without_escape"])
        self.assertEqual(diag["covered_dimensions"]["repeated_observations"], "actionable_repetition")

        props = discovery.proposals(self.cfg, prof_mem, report)
        by_strat = {p["strategy"]: p for p in props}
        self.assertIn("break_escapable_repetition", by_strat)
        ov = by_strat["break_escapable_repetition"]["overrides"]
        self.assertIn("eval.repeat_penalty", ov)
        self.assertEqual(ov["settings.eval.memory"], 1)

    def test_misleading_signal_high_value_accuracy_with_poor_actions(self) -> None:
        report = {
            "plateau": {"status": "plateau", "version": 60, "evaluations": 8, "recent": {"mean": 0.10}},
            "metrics": [
                {
                    "version": 60,
                    "explained_variance": 0.93,
                    "loss_v": 0.01,
                    "entropy": 0.55,
                    "fresh_steps": 2048,
                    "stale_steps": 0,
                    "clip_frac": 0.05,
                }
            ],
            "mistake_report": {
                "games": {"count": 50, "decisions": 400, "wins": 5, "errors": 0},
                "sources": {
                    "reference_bot": {"available": True, "flagged": 60},
                    "lookahead": {"available": True, "flagged": 45},
                    "value_drop": {"available": True, "flagged": 1},
                    "confident_win": {"available": True, "flagged": 0},
                },
                "items": [{"source": "reference_bot", "reference_regret": 0.6}],
            },
        }
        diag = discovery.diagnose(self.cfg, self.prof, report)
        self.assertTrue(diag["misleading_signals"]["high_value_accuracy_with_poor_actions"])
        self.assertEqual(diag["covered_dimensions"]["value_calibration"], "misleading_high_accuracy_poor_actions")

        props = discovery.proposals(self.cfg, self.prof, report)
        strategies = [p["strategy"] for p in props]
        self.assertIn("policy_exploration_and_credit_assignment", strategies)
        # Critic is accurate; must NOT recommend naive critic-only value_coef increase
        self.assertNotIn("tune_value_calibration", strategies)

    def test_reward_sparsity_and_missing_historical_context(self) -> None:
        sparse_prof = _synthetic_profile("sparse_game", win_rate=0.0, reward_sparsity=0.999, reference_bot=False, snapshot_restore=False)
        diag = discovery.diagnose(self.cfg, sparse_prof, {})
        self.assertEqual(diag["covered_dimensions"]["reward_sparsity"], "sparse")
        self.assertEqual(diag["covered_dimensions"]["teacher_disagreement"], "unavailable")
        self.assertEqual(diag["covered_dimensions"]["missing_historical_context"], "incomplete")

        props = discovery.proposals(self.cfg, sparse_prof, {})
        strategies = [p["strategy"] for p in props]
        self.assertIn("sparse_reward_horizon_and_exploration", strategies)
        self.assertNotIn("enable_lookahead_hints", strategies)
        self.assertNotIn("increase_reference_opponent_mix", strategies)

    def test_benign_teacher_disagreement_and_multiplayer_reference_mix(self) -> None:
        # Student stronger than teacher: disagreement is benign, not costly
        report_benign = {
            "plateau": {"status": "plateau", "version": 50, "evaluations": 6, "recent": {"mean": 0.80}},
            "teacher": {"disagreement_rate": 0.45, "teacher_win_rate": 0.65, "student_win_rate": 0.80},
        }
        diag_benign = discovery.diagnose(self.cfg, self.prof, report_benign)
        self.assertEqual(diag_benign["covered_dimensions"]["teacher_disagreement"], "benign_or_student_stronger")

        # Multiplayer costly teacher disagreement -> proposes selfplay.reference mix
        mp_cfg = discovery.load_config(REPO_ROOT / "configs" / "toy_mp.toml")
        mp_prof = _synthetic_profile("toy_market", multiplayer=True, players_max=3, reference_bot=True, ref_win_rate=0.60)
        report_mp = {
            "plateau": {"status": "plateau", "version": 50, "evaluations": 6, "recent": {"mean": 0.15}},
            "mistake_report": {
                "games": {"count": 40, "decisions": 400, "wins": 6, "errors": 0},
                "sources": {"reference_bot": {"available": True, "flagged": 50}},
                "items": [{"source": "reference_bot", "reference_regret": 0.4}],
            },
        }
        props_mp = discovery.proposals(mp_cfg, mp_prof, report_mp)
        by_strat = {p["strategy"]: p for p in props_mp}
        self.assertIn("increase_reference_opponent_mix", by_strat)
        self.assertIn("selfplay.reference", by_strat["increase_reference_opponent_mix"]["overrides"])

    def test_proposals_reads_run_dir_artifacts_and_decisions_repetition(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            run_dir = Path(tmp)
            (run_dir / "report").mkdir()
            (run_dir / "eval.jsonl").write_text(
                json.dumps({"version": 10, "score": 0.30}) + "\n"
                + json.dumps({
                    "version": 30,
                    "score": 0.31,
                    "plateau": {"status": "plateau", "version": 30, "evaluations": 6, "recent": {"mean": 0.31}},
                }) + "\n",
                encoding="utf-8",
            )
            (run_dir / "metrics.jsonl").write_text(
                json.dumps({"version": 30, "explained_variance": 0.55, "entropy": 0.6, "fresh_steps": 2048, "stale_steps": 0, "clip_frac": 0.08}) + "\n",
                encoding="utf-8",
            )
            (run_dir / "report" / "report.json").write_text(
                json.dumps({"games": {"count": 20, "decisions": 100, "wins": 6, "errors": 0}, "sources": {}, "items": []}),
                encoding="utf-8",
            )
            # Decisions with repeated state and only 1 legal action (inescapable)
            decisions = [
                {"seed": 1, "obs_hash": "dead_state", "probabilities": [1.0], "value": 0.0, "score": 0.0}
                for _ in range(10)
            ]
            (run_dir / "report" / "decisions.jsonl").write_text(
                "\n".join(json.dumps(d) for d in decisions) + "\n",
                encoding="utf-8",
            )
            diag = discovery.diagnose(self.cfg, self.prof, {"run_dir": str(run_dir)})
            self.assertEqual(diag["plateau_status"], "plateau")
            self.assertTrue(diag["misleading_signals"]["repeated_positions_without_escape"])
            self.assertEqual(diag["context_summary"]["decision_rows"], 10)


class TestIssue23HistoryRecommendations(unittest.TestCase):
    """Issue #23: History recommendations, compatibility filtering, and held-out evaluation."""

    def setUp(self) -> None:
        self.cfg = discovery.load_config(REPO_ROOT / "configs" / "toy.toml")
        self.prof_sp_short = _synthetic_profile(
            "target_duel",
            game_version="2",
            multiplayer=False,
            mean_steps=15.0,
            mean_actions=5.0,
            win_rate=0.18,
            reward_sparsity=0.90,
            snapshot_restore=True,
            reference_bot=True,
        )
        self.prof_sp_similar = _synthetic_profile(
            "similar_duel",
            game_version="1",
            multiplayer=False,
            mean_steps=18.0,
            mean_actions=6.0,
            win_rate=0.15,
            reward_sparsity=0.91,
            snapshot_restore=True,
            reference_bot=True,
        )
        self.prof_mp_far = _synthetic_profile(
            "hextrade_like",
            game_version="1",
            multiplayer=True,
            players_max=4,
            mean_steps=250.0,
            mean_actions=24.0,
            win_rate=0.25,
            reward_sparsity=0.99,
            has_privileged=True,
            forbid_private=True,
        )

    def test_profile_similarity_orders_similar_above_distant(self) -> None:
        same = discovery.profile_similarity(self.prof_sp_short, self.prof_sp_short)
        sim_near = discovery.profile_similarity(self.prof_sp_short, self.prof_sp_similar)
        sim_far = discovery.profile_similarity(self.prof_sp_short, self.prof_mp_far)

        self.assertAlmostEqual(same["similarity"], 1.0, places=5)
        self.assertGreater(sim_near["similarity"], sim_far["similarity"])
        self.assertGreater(sim_near["similarity"], 0.7)
        self.assertLess(sim_far["similarity"], 0.5)

    def test_compatibility_filtering_versions_budgets_objectives_assistance_and_test_split(self) -> None:
        history = [
            # Compatible positive run on similar game
            {
                "run_id": "good_similar_1",
                "game": "similar_duel",
                "game_version": "1",
                "profile": self.prof_sp_similar,
                "strategy": "higher_entropy",
                "overrides": {"train.entropy_coef": 0.025},
                "objective": "win-rate",
                "budget": {"updates": 40, "inference_ms": 5.0},
                "assistance": {"public_hints": True},
                "split": "selection",
                "outcome": {"delta": 0.09, "score": 0.69, "status": "keep"},
            },
            # Incompatible same-game old version
            {
                "run_id": "old_version_run",
                "game": "target_duel",
                "game_version": "1",
                "profile": self.prof_sp_short,
                "overrides": {"train.lr": 1e-4},
                "objective": "win-rate",
                "budget": {"updates": 40, "inference_ms": 5.0},
                "assistance": {},
                "split": "selection",
                "outcome": {"delta": 0.15, "score": 0.75, "status": "keep"},
            },
            # Incompatible objective
            {
                "run_id": "wrong_objective",
                "game": "similar_duel",
                "game_version": "1",
                "profile": self.prof_sp_similar,
                "overrides": {"train.lr": 5e-4},
                "objective": "training-efficiency",
                "budget": {"updates": 40, "inference_ms": 5.0},
                "assistance": {},
                "split": "selection",
                "outcome": {"delta": 0.12, "score": 0.72, "status": "keep"},
            },
            # Exceeds inference budget
            {
                "run_id": "too_slow_inference",
                "game": "similar_duel",
                "game_version": "1",
                "profile": self.prof_sp_similar,
                "overrides": {"model.d_model": 512},
                "objective": "win-rate",
                "budget": {"updates": 40, "inference_ms": 50.0},
                "assistance": {},
                "split": "selection",
                "outcome": {"delta": 0.14, "score": 0.74, "status": "keep"},
            },
            # Incompatible training budget (100x larger)
            {
                "run_id": "huge_budget",
                "game": "similar_duel",
                "game_version": "1",
                "profile": self.prof_sp_similar,
                "overrides": {"train.gamma": 0.999},
                "objective": "win-rate",
                "budget": {"updates": 4000, "inference_ms": 4.0},
                "assistance": {},
                "split": "selection",
                "outcome": {"delta": 0.11, "score": 0.71, "status": "keep"},
            },
            # Disallowed assistance (search)
            {
                "run_id": "disallowed_search",
                "game": "similar_duel",
                "game_version": "1",
                "profile": self.prof_sp_similar,
                "overrides": {"hints.lookahead.enabled": True},
                "objective": "win-rate",
                "budget": {"updates": 40, "inference_ms": 8.0},
                "assistance": {"search": True},
                "split": "selection",
                "outcome": {"delta": 0.20, "score": 0.80, "status": "keep"},
            },
            # Reserved test split leakage (MUST BE EXCLUDED)
            {
                "run_id": "leaked_test_run",
                "game": "similar_duel",
                "game_version": "1",
                "profile": self.prof_sp_similar,
                "overrides": {"train.clip": 0.15},
                "objective": "win-rate",
                "budget": {"updates": 40, "inference_ms": 5.0},
                "assistance": {},
                "split": "test",
                "outcome": {"delta": 0.25, "score": 0.85, "status": "keep"},
            },
        ]

        compat, excluded = discovery.filter_compatible_history(
            history,
            self.prof_sp_short,
            objective="win-rate",
            budget={"updates": 50, "inference_ms": 10.0},
            allowed_assistance={"public_hints"},
        )
        self.assertEqual([r["_run_id"] for r in compat], ["good_similar_1"])
        exc_by_id = {e["run_id"]: e["reason"] for e in excluded}
        self.assertIn("incompatible_game_version", exc_by_id["old_version_run"])
        self.assertIn("incompatible_objective", exc_by_id["wrong_objective"])
        self.assertIn("exceeds_inference_budget", exc_by_id["too_slow_inference"])
        self.assertIn("incompatible_budget_updates", exc_by_id["huge_budget"])
        self.assertIn("incompatible_assistance", exc_by_id["disallowed_search"])
        self.assertEqual(exc_by_id["leaked_test_run"], "test_split_leakage")

    def test_recommendations_provenance_cold_start_exploration_and_disable(self) -> None:
        history = [
            {
                "run_id": "hist_win_a",
                "game": "similar_duel",
                "game_version": "1",
                "profile": self.prof_sp_similar,
                "strategy": "tuned_entropy",
                "overrides": {"train.entropy_coef": 0.025},
                "objective": "win-rate",
                "split": "selection",
                "outcome": {"delta": 0.08, "score": 0.68, "status": "keep"},
            },
            {
                "run_id": "hist_loss_b",
                "game": "similar_duel",
                "game_version": "1",
                "profile": self.prof_sp_similar,
                "strategy": "bad_lr",
                "overrides": {"train.lr": 0.01},
                "objective": "win-rate",
                "split": "selection",
                "outcome": {"delta": -0.12, "score": 0.40, "status": "reject"},
            },
        ]

        rec = discovery.recommend_recipes(
            self.cfg,
            self.prof_sp_short,
            history,
            enabled=True,
            objective="win-rate",
            max_recommendations=5,
            exploration_slots=1,
            seed=7,
        )
        self.assertTrue(rec["enabled"])
        self.assertFalse(rec["cold_start"])
        cands = rec["candidates"]

        # Must contain explicit cold-start baseline, history pick with provenance, AND exploration
        self.assertTrue(any(c["is_cold_start_baseline"] and c["overrides"] == {} for c in cands))
        self.assertTrue(any(c["is_exploration"] for c in cands))
        hist_cands = [c for c in cands if c["kind"] == "history_recommended"]
        self.assertEqual(len(hist_cands), 1)
        self.assertEqual(hist_cands[0]["overrides"], {"train.entropy_coef": 0.025})
        self.assertEqual([r["run_id"] for r in hist_cands[0]["contributing_runs"]], ["hist_win_a"])

        # Negative-delta recipe was penalized and excluded from positive recommendations
        self.assertEqual(len(rec["penalized_recipes"]), 1)
        self.assertEqual(rec["penalized_recipes"][0]["overrides"], {"train.lr": 0.01})

        # Disabling recommendations cleanly removes history influence
        rec_off = discovery.recommend_recipes(
            self.cfg,
            self.prof_sp_short,
            history,
            enabled=False,
            objective="win-rate",
        )
        self.assertFalse(rec_off["enabled"])
        self.assertIsNotNone(rec_off["disabled_reason"])
        self.assertTrue(rec_off["cold_start"])
        self.assertTrue(all(c["contributing_runs"] == [] for c in rec_off["candidates"]))
        self.assertTrue(any(c["is_cold_start_baseline"] for c in rec_off["candidates"]))
        self.assertTrue(any(c["is_exploration"] for c in rec_off["candidates"]))

        # proposals() also respects use_history=False
        props_off = discovery.proposals(self.cfg, self.prof_sp_short, {}, history=history, use_history=False)
        self.assertTrue(all(p["contributing_runs"] == [] for p in props_off))

    def test_recommendations_load_from_sqlite_store_and_jsonl(self) -> None:
        rec_row = {
            "run_id": "sql_run_1",
            "game": "similar_duel",
            "game_version": "1",
            "profile": self.prof_sp_similar,
            "strategy": "sql_tuned_lr",
            "overrides": {"train.lr": 0.0005},
            "objective": "win-rate",
            "split": "selection",
            "delta": 0.07,
            "score": 0.67,
            "status": "keep",
        }
        with tempfile.TemporaryDirectory() as tmp:
            db_path = Path(tmp) / "history.sqlite"
            conn = sqlite3.connect(db_path)
            conn.execute("CREATE TABLE runs(path TEXT PRIMARY KEY, data TEXT)")
            conn.execute("INSERT INTO runs VALUES (?, ?)", ("/tmp/r1/manifest.json", json.dumps(rec_row)))
            conn.commit()

            rec_db = discovery.recommend_recipes(self.cfg, self.prof_sp_short, conn, objective="win-rate")
            conn.close()
            self.assertFalse(rec_db["cold_start"])
            self.assertTrue(any(c["overrides"] == {"train.lr": 0.0005} for c in rec_db["candidates"]))

            jsonl_path = Path(tmp) / "history.jsonl"
            jsonl_path.write_text(json.dumps(rec_row) + "\n", encoding="utf-8")
            rec_jsonl = discovery.recommend_recipes(self.cfg, self.prof_sp_short, jsonl_path, objective="win-rate")
            self.assertTrue(any(c["overrides"] == {"train.lr": 0.0005} for c in rec_jsonl["candidates"]))

    def test_held_out_evaluation_equal_compute_leakage_prevention_and_negative_transfer(self) -> None:
        prof_a = _synthetic_profile("held_out_positive", mean_steps=16.0, mean_actions=5.0, win_rate=0.18)
        prof_b = _synthetic_profile("held_out_negative", mean_steps=17.0, mean_actions=5.5, win_rate=0.17)

        ov_good_transfer = {"train.entropy_coef": 0.025}
        ov_leaked_self = {"train.lr": 0.000123}
        ov_leaked_test = {"train.clip": 0.111}

        history = [
            # Legitimate prior game record favoring ov_good_transfer
            {
                "run_id": "prior_duel_1",
                "game": "prior_duel",
                "game_version": "1",
                "profile": self.prof_sp_similar,
                "strategy": "prior_entropy",
                "overrides": ov_good_transfer,
                "objective": "win-rate",
                "split": "selection",
                "outcome": {"delta": 0.12, "score": 0.72, "status": "keep"},
            },
            # Leakage trap 1: record from held_out_positive itself (MUST be excluded!)
            {
                "run_id": "leak_self_run",
                "game": "held_out_positive",
                "game_version": "1",
                "profile": prof_a,
                "strategy": "leaked_self",
                "overrides": ov_leaked_self,
                "objective": "win-rate",
                "split": "selection",
                "outcome": {"delta": 0.50, "score": 0.99, "status": "keep"},
            },
            # Leakage trap 2: record from reserved test split (MUST be excluded!)
            {
                "run_id": "leak_test_run",
                "game": "prior_duel",
                "game_version": "1",
                "profile": self.prof_sp_similar,
                "strategy": "leaked_test",
                "overrides": ov_leaked_test,
                "objective": "win-rate",
                "split": "test",
                "outcome": {"delta": 0.60, "score": 0.99, "status": "keep"},
            },
        ]

        sig_good = json.dumps(ov_good_transfer, sort_keys=True, separators=(",", ":"))
        held_out_games = [
            {
                "game": "held_out_positive",
                "config": self.cfg,
                "profile": prof_a,
                "outcomes": {
                    "{}": 0.45,
                    sig_good: 0.62,  # positive transfer (+0.17 over fixed baseline)
                },
            },
            {
                "game": "held_out_negative",
                "config": self.cfg,
                "profile": prof_b,
                "outcomes": {
                    "{}": 0.50,
                    sig_good: 0.35,  # negative transfer (-0.15 vs fixed baseline with compute_budget=1!)
                },
            },
        ]

        # With compute_budget=1: recommended arm picks top history recipe (sig_good);
        # fixed arm runs fixed starting recipe ({}) -> equal compute (1 trial each).
        result = discovery.evaluate_recommendations(
            history,
            held_out_games,
            compute_budget=1,
            fixed_baseline_recipes=[{}],
            objective="win-rate",
            seed=42,
        )

        self.assertTrue(result["equal_compute_verified"])
        self.assertTrue(result["leakage_verified"])
        self.assertEqual(result["held_out_games_count"], 2)
        self.assertEqual(result["wins"], 1)
        self.assertEqual(result["losses"], 1)
        self.assertEqual(result["negative_transfer_count"], 1)
        self.assertAlmostEqual(result["negative_transfer_rate"], 0.5, places=6)
        self.assertEqual(result["negative_transfer_games"][0]["game"], "held_out_negative")
        self.assertLess(result["negative_transfer_games"][0]["transfer_delta"], 0.0)
        self.assertEqual(
            [r["run_id"] for r in result["negative_transfer_games"][0]["contributing_runs"]],
            ["prior_duel_1"],
        )
        # Ensure neither leaked recipe was ever chosen
        for row in result["per_game"]:
            self.assertNotEqual(row["recommended_best_recipe"], ov_leaked_self)
            self.assertNotEqual(row["recommended_best_recipe"], ov_leaked_test)


if __name__ == "__main__":
    unittest.main()
