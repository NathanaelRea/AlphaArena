"""Select archived checkpoints and graph scores using cumulative training counters."""

import json
import math
import re
from pathlib import Path
from xml.sax.saxutils import escape


def archive(run: Path, points: int | None) -> list[dict]:
    """Read only the Mojo header. Counters, unlike metrics.elapsed_s, span resumes."""
    paths = {}
    for path in (run / "checkpoints").glob("v*.aa"):
        match = re.fullmatch(r"v([0-9]+)\.aa", path.name)
        if match:
            version = int(match[1])
            if version in paths:
                raise ValueError(f"ambiguous checkpoints for version {version}")
            paths[version] = path
    if not paths:
        raise ValueError(f"no numbered checkpoints in {run}/checkpoints")
    versions = sorted(paths)
    if points is not None:
        if points < 2:
            raise ValueError("--points must be at least 2")
        if points < len(versions):
            versions = [
                versions[round(i * (len(versions) - 1) / (points - 1))]
                for i in range(points)
            ]
    rows: list[dict] = []
    for version in versions:
        path = paths[version]
        with path.open("rb") as stream:
            fields = []
            for _ in range(4):
                size = int.from_bytes(stream.read(8), "little")
                if not 0 < size <= 64 * 1024 * 1024:
                    raise ValueError(f"invalid checkpoint header in {path}")
                fields.append(stream.read(size))
        if fields[0] != b"AlphaArena Mojo 1":
            raise ValueError(f"unsupported checkpoint format in {path}")
        metadata = json.loads(fields[3])
        totals = metadata.get("counters", {})
        # The initial self-play pool snapshot is captured before the trainer
        # creates the first cumulative counters. Later snapshots must have them.
        if version == 0 and totals == {}:
            totals = {"env_steps": 0, "seconds": 0}
        steps = totals.get("env_steps")
        seconds = totals.get("seconds")
        if metadata.get("version") != version:
            raise ValueError(f"incorrect checkpoint version in {path}")
        if (
            not isinstance(steps, int)
            or steps < 0
            or not isinstance(seconds, (float, int))
            or not math.isfinite(seconds)
            or seconds < 0
        ):
            raise ValueError(
                f"missing or invalid cumulative training counters in {path}"
            )
        if rows and (steps < rows[-1]["env_steps"] or seconds < rows[-1]["elapsed_s"]):
            raise ValueError(f"training counters decreased at {path}")
        rows.append(
            {
                "version": version,
                "checkpoint": str(path),
                "env_steps": steps,
                "elapsed_s": seconds,
                "levels": [],
            }
        )
    return rows


def curve_svg(points):
    """Each row plots score against training seconds and environment steps."""
    height = 206 * len(points[0]["levels"])
    svg = [
        f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 840 {height}" font-family="sans-serif" font-size="12" fill="#253145">',
        '<rect width="100%" height="100%" fill="#fff"/>',
    ]
    for i, level in enumerate(points[0]["levels"]):
        baseline = level["score"]["mean_b"]
        top = 206 * i + 38
        svg.append(
            f'<text x="12" y="{top - 17}" font-weight="bold">{escape(level["level"])} · Player score (blue) and baseline (dashed)</text>'
        )
        for left, key, label in [
            (42, "elapsed_s", "Training seconds"),
            (460, "env_steps", "Environment steps"),
        ]:
            end = points[-1][key]
            for score in (0, 0.5, 1):
                y = top + 126 * (1 - score)
                svg.extend(
                    [
                        f'<text x="{left - 8}" y="{y + 4}" text-anchor="end">{score}</text>',
                        f'<path d="M{left} {y}h350" stroke="#d4dce6"/>',
                    ]
                )
            svg.extend(
                [
                    f'<text x="{left}" y="{top + 146}">0</text>',
                    f'<text x="{left + 175}" y="{top + 146}" text-anchor="middle">{label}</text>',
                    f'<text x="{left + 350}" y="{top + 146}" text-anchor="end">{end:,.0f}</text>',
                    f'<path d="M{left} {top + 126 * (1 - baseline)}h350" stroke="#566883" stroke-dasharray="5 4" stroke-width="2"/>',
                ]
            )
            coords = []
            for p in points:
                score = p["levels"][i]["score"]["mean_a"]
                x = left + 350 * p[key] / (end or 1)
                y = top + 126 * (1 - score)
                coords.append(f"{x:.2f},{y:.2f}")
                svg.append(
                    f'<circle cx="{x}" cy="{y}" r="3" fill="#066fc2"><title>v{p["version"]} · {score:.3f}</title></circle>'
                )
            svg.append(
                f'<polyline points="{" ".join(coords)}" fill="none" stroke="#066fc2" stroke-width="2"/>'
            )
    return "\n".join([*svg, "</svg>"])
