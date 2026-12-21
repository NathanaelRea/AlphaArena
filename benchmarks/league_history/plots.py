"""Optional PNG export. matplotlib is imported only here and only when `dashboard --png` is used."""

from __future__ import annotations

from pathlib import Path
from typing import Any


class PlotsUnavailable(RuntimeError):
    pass


def write_png(summary: dict[str, Any], out_dir: Path) -> list[Path]:
    """Strength by environment steps and by decision latency, one PNG each."""
    try:
        import matplotlib

        matplotlib.use("Agg")
        import matplotlib.pyplot as plt
    except ImportError as error:
        raise PlotsUnavailable(
            "PNG export needs matplotlib, which AlphaArena does not depend on. "
            "Try `uv run --with matplotlib python -m benchmarks.league_history dashboard ... --png DIR`"
        ) from error
    checkpoints = [p for p in summary["players"] if p["kind"] == "checkpoint"]
    rated = any(p["elo"] is not None for p in checkpoints)
    primary = summary["primary_opponent"]

    def strength(player: dict[str, Any]) -> tuple[Any, Any]:
        if rated:
            return player["elo"], player["elo_ci95"]
        data = player["evals"].get(primary, {})
        return data.get("score"), data.get("score_ci95")

    out_dir.mkdir(parents=True, exist_ok=True)
    written = []
    axes = (
        ("steps", "Environment steps", lambda p: (p.get("cost") or {}).get("env_steps")),
        ("latency", "Mean latency per decision (ms, batch 1)", lambda p: p["latency_ms"]),
    )
    for name, x_label, x_of in axes:
        figure, axis = plt.subplots(figsize=(7, 4), dpi=150)
        for run in sorted({p["run"] for p in checkpoints}):
            rows = [(x_of(p), *strength(p)) for p in checkpoints if p["run"] == run]
            rows = sorted(r for r in rows if r[0] is not None and r[1] is not None)
            if not rows:
                continue
            xs, ys = [r[0] for r in rows], [r[1] for r in rows]
            errors = [[y - (ci[0] if ci and ci[0] is not None else y) for y, ci in zip(ys, (r[2] for r in rows))],
                      [(ci[1] if ci and ci[1] is not None else y) - y for y, ci in zip(ys, (r[2] for r in rows))]]  # fmt: skip
            axis.errorbar(xs, ys, yerr=errors, marker="o", linewidth=2 if name == "steps" else 0, elinewidth=1,
                          capsize=2, label=run)  # fmt: skip
        if name == "steps":
            for player in summary["players"]:
                if player["kind"] == "roster" and strength(player)[0] is not None:
                    axis.axhline(strength(player)[0], linestyle="--", linewidth=1, color="gray")
                    axis.annotate(player["label"], (1.0, strength(player)[0]), xycoords=("axes fraction", "data"),
                                  fontsize=8, color="gray", ha="right", va="bottom")  # fmt: skip
        axis.set_xlabel(x_label)
        axis.set_ylabel("Elo (anchor = 0)" if rated else f"Mean score vs {primary}")
        axis.set_title(f"{summary['game'] or summary['league_id']}: strength by {name}")
        axis.grid(alpha=0.25)
        if len({p["run"] for p in checkpoints}) > 1:
            axis.legend(fontsize=8)
        path = out_dir / f"{summary['league_id']}-{name}.png"
        figure.tight_layout()
        figure.savefig(path)
        plt.close(figure)
        written.append(path)
    return written
