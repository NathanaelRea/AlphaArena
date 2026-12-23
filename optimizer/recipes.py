"""One-factor alternatives. A recipe changes only its declared defaults."""

import json
from itertools import combinations

SIZES = {
    "micro": (32, 1, 2),
    "compact": (48, 2, 2),
    "light": (64, 2, 4),
    "tiny": (80, 2, 4),
    "base": (96, 3, 4),
    "standard": (128, 3, 4),
    "small": (160, 4, 4),
    "wide": (192, 4, 4),
    "deep": (256, 6, 8),
    "medium": (320, 6, 8),
    "large": (512, 10, 8),
    "xl": (768, 12, 12),
}
STRATEGIES = (
    "size",
    "sampling",
    "ppo",
    "exploration",
    "reward",
    "hints",
    "memory",
    "critic",
    "selfplay",
    "teacher",
    "search",
    "longer",
    "architecture",
)


def flags(values):
    return [
        arg
        for key, value in sorted(values.items())
        for arg in ("--set", key + "=" + json.dumps(value, separators=(",", ":")))
    ]


def split_seeds(cfg, games, *, audit=False):
    from pathlib import Path

    s = cfg["seeds"]
    if s["test_count"] and s["test_start"] + s["test_count"] > s["train_start"]:
        raise ValueError("reserved test seeds must precede the training stream")
    if s["eval_file"]:
        path = Path(s["eval_file"])
        if not path.exists():
            path = Path(cfg["_config_path"]).parent / path
        text = path.read_text()
        try:
            pool = json.loads(text)
        except ValueError:
            pool = list(map(int, text.split()))
        if isinstance(pool, dict):
            pool = pool["seeds"]
    else:
        pool = list(range(s["eval_start"], s["eval_start"] + s["eval_count"]))
    if not isinstance(pool, list) or not all(type(x) is int for x in pool):
        raise ValueError("expected a list of integer seeds")
    parts = 3 if audit else 2
    if len(pool) < parts * games or len(set(pool)) != len(pool):
        raise ValueError(f"need at least {parts} * --games distinct validation seeds")
    for seed in pool:
        if (
            type(seed) is not int
            or not 0 <= seed < s["train_start"]
            or (s["test_start"] <= seed < s["test_start"] + s["test_count"])
        ):
            raise ValueError("invalid validation seed or overlap with train/test")
    panels = {"selection": pool[:games], "confirmation": pool[-games:]}
    if audit:
        panels["audit"] = pool[games : 2 * games]
    return panels


def recipe(name, strategy, overrides, reason, **extra):
    return dict(name=name, strategy=strategy, overrides=overrides, reason=reason, **extra)


CONTROL = recipe("control", "control", {}, "Unchanged PPO control")


def neighboring_sizes(model):
    """Bracket the resolved control by approximate transformer block weight count.

    With fixed ff_mult, block weight count scales as width squared times depth.
    At either end try two presets on the available side. Never duplicate the control.
    """
    target = model["n_layers"] * model["d_model"] ** 2
    sizes = sorted((depth * width**2, name) for name, (width, depth, _) in SIZES.items())
    smaller = [name for cost, name in reversed(sizes) if cost < target]
    larger = [name for cost, name in sizes if cost > target]
    return smaller[:1] + larger[:1] if smaller and larger else (smaller or larger)[:2]


def candidates(cfg, schema, raw, args):
    choices, skipped = [], {}
    caps = schema["capabilities"]
    t, model = cfg["train"], cfg["model"]

    def add(name, strategy, changes, reason, *, requires=True, **extra):
        if strategy not in args.strategies:
            skipped[strategy] = "excluded by strategy filter"
        elif requires is not True:
            skipped[name] = requires
        elif args.checkpoint and any(
            k in changes for k in ("model.d_model", "model.n_layers", "model.n_heads")
        ):
            skipped[name] = "architecture changes require a scratch comparison"
        else:
            choices.append(recipe(name, strategy, changes, reason, **extra))

    sizes = neighboring_sizes(model) if args.sizes == ["auto"] else args.sizes
    for size in sizes:
        width, layers, heads = SIZES[size]
        add(
            size,
            "size",
            {
                "model.d_model": width,
                "model.n_layers": layers,
                "model.n_heads": heads,
                "model.head_hidden": width * 2,
            },
            f"Measure capacity at width {width}, depth {layers}",
        )
    add(
        "sampled" if cfg["eval"]["greedy"] else "greedy",
        "sampling",
        {"eval.greedy": not cfg["eval"]["greedy"]},
        "Compare greedy and sampled actions on the same trained weights",
        shared=True,
    )
    add(
        "credit",
        "ppo",
        {"train.gamma": 1.0 if t["gamma"] < 1 else 0.99},
        "Test sensitivity to delayed outcomes",
    )
    add(
        "entropy",
        "exploration",
        {"train.entropy_coef": max(0.01, t["entropy_coef"] * 2)},
        "Increase exploration pressure",
    )
    add(
        "history",
        "memory",
        {"history.enabled": not cfg.get("history", {}).get("enabled")},
        "Ablate bounded acting-seat history",
        requires="history" in cfg or "public history unavailable",
    )
    history = cfg.get("history", {})
    if history.get("enabled") and history["length"] < 64:
        length = min(64, 2 * history["length"])
        add(
            "long-history",
            "memory",
            {"history.length": length},
            f"Keep the last {length} public actions to test whether earlier cues matter",
            requires=not args.checkpoint or "history length changes require a scratch comparison",
        )
    groups = cfg["hints"]["disable_groups"]
    public = {
        f.get("hint_group")
        for entity in raw["entity_types"]
        for f in entity["fields"]
        if not f.get("privileged")
    } | {f.get("hint_group") for f in raw.get("action_fields", []) if not f.get("privileged")}
    for i, group in enumerate(sorted(public - {None, ""})):
        add(
            f"hint-{i}",
            "hints",
            {"hints.disable_groups": sorted(set(groups) ^ {group})},
            f"Ablate public group {group}",
        )
    if not any(public):
        skipped["hints"] = "no grouped public fields"
    private = any(f.get("privileged") for e in raw["entity_types"] for f in e["fields"])
    add(
        "critic",
        "critic",
        {"model.privileged_critic": not model.get("privileged_critic", True)},
        "Ablate critic-only inputs",
        requires=private or "no private critic fields",
    )
    add(
        "win-only",
        "reward",
        {"reward.shaping": [], "reward.win_only": True},
        "Remove auxiliary rewards and train on wins",
    )
    if args.potential:
        add(
            "potential",
            "reward",
            {
                "reward.shaping": [
                    {"field": args.potential, "kind": "potential", "weight": args.potential_weight}
                ]
            },
            "Test public potential shaping",
        )
    else:
        skipped["potential"] = "no --potential field specified"
    add(
        "pool",
        "selfplay",
        {
            "selfplay.snapshot_sampling": "hard",
            "selfplay.curriculum": [{"from": 0, "random": 1}, {"from": 1, "ramp": 3, "random": 0}],
        },
        "Move from random opponents toward hard snapshots",
        requires=schema["players"]["max"] > 1 or "single player",
    )
    for planner in ("rollout", "beam", "mcts"):
        needs = {"sample_hidden", "snapshot_restore"}
        if planner == "beam" or cfg.get("plan", {}).get("leaf") == "value":
            needs.add("heuristic_value")
        if planner == "mcts":
            needs.add("observation_key")
        missing = sorted(needs - set(caps))
        allowed = True
        if args.objective == "single-pass":
            allowed = "single-pass constraint"
        elif missing:
            allowed = "missing " + ", ".join(missing)
        elif cfg.get("history", {}).get("enabled"):
            allowed = "checkpoint continuation cannot replay public history"
        # Bound exploration even if the standalone planner is configured for full games.
        limits = cfg.get("plan", {})
        changes = {}
        if not limits.get("sim_steps"):
            changes["plan.sim_steps"] = 128
        if not limits.get("depth"):
            changes["plan.depth"] = 2
        if args.inference_budget_ms:
            changes["plan.seconds"] = min(
                limits.get("seconds") or float("inf"), args.inference_budget_ms / 1000
            )
        add(
            planner,
            "search",
            changes,
            "Measure online planning with the same checkpoint",
            planner=planner,
            requires=allowed,
        )
    add(
        "gae",
        "ppo",
        {"train.gae_lambda": 0.99 if t["gae_lambda"] != 0.99 else 0.95},
        "Test longer advantage traces",
    )
    add(
        "segments",
        "ppo",
        {"train.segment_steps": max(1, t["segment_steps"] * 2)},
        "Change bootstrap frequency",
    )
    add(
        "decay",
        "exploration",
        {"train.entropy_coef_final": 0.001, "train.entropy_decay_end": max(2, args.updates)},
        "Anneal exploration",
    )
    add(
        "bootstrap",
        "ppo",
        {"train.truncation": "bootstrap"},
        "Bootstrap cut games instead of discarding them",
        requires=t["truncation"] != "bootstrap" or "already bootstrapping",
    )
    add(
        "heads",
        "architecture",
        {"model.n_heads": 1 if model["n_heads"] > 1 else 2},
        "Change attention partitioning at fixed width",
    )
    add("longer", "longer", {}, "Check whether more PPO alone helps", multiplier=2)
    return choices, skipped


def combine(winners):
    for a, b in combinations(winners, 2):
        if a["strategy"] == b["strategy"] == "memory":
            # Disabling history makes a second edit to its length meaningless.
            continue
        x, y = a["overrides"], b["overrides"]
        if x and y and not a.get("planner") and not b.get("planner") and x.keys().isdisjoint(y):
            return recipe(
                a["name"] + "+" + b["name"],
                "combination",
                x | y,
                "Compare independent factors to each parent and control",
                parents=[a["name"], b["name"]],
            )
