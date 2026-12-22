#!/usr/bin/env python3
"""The charts of docs/technical-report.md, as static SVG, from the measurements in
benchmarks/technical_report/data.

    python3 benchmarks/technical_report/figures.py                     # every chart, into docs/images
    python3 benchmarks/technical_report/figures.py learning-curves     # one chart

No dependencies. Each chart sits on its own white card, so it reads the same in GitHub's light and
dark themes. Colors are fixed categorical slots, assigned in order and never cycled.
"""
import argparse
import json
import math
import statistics
from collections import defaultdict
from pathlib import Path
from xml.sax.saxutils import escape

ROOT = Path(__file__).resolve().parents[2]
DATA = ROOT / "benchmarks/technical_report/data"
IMAGES = ROOT / "docs/images"
FONT = "system-ui, -apple-system, 'Segoe UI', Helvetica, Arial, sans-serif"
SURFACE, INK, INK2 = "#ffffff", "#191919", "#666666"
GRID, AXIS, RING, SHADE = "#e7e7e7", "#c2c2c2", "rgba(11,11,11,0.10)", "#ececec"
SERIES = ["#257de0", "#f47230", "#00b894", "#f2a600"]  # categorical slots 1-4, fixed order
OTHER = "#b4b4b4"  # neutral, for a folded "other" part
ARMS = [("base", "Default recipe (2 epochs)"), ("ep4", "4 epochs"), ("e4v", "4 epochs + value normalization")]


def jsonl(name):
    with open(DATA / name) as f:
        return [json.loads(line) for line in f]


def load(name):
    with open(DATA / name) as f:
        return json.load(f)


def text_width(s, size):
    return len(s) * size * 0.56


def text(x, y, s, size=12, color=INK2, weight=400, anchor="start"):
    return (f'<text x="{x:.1f}" y="{y:.1f}" font-size="{size}" fill="{color}" font-weight="{weight}" '
            f'text-anchor="{anchor}">{escape(s)}</text>')


def card(width, height, body, title):
    return (f'<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="{height}" '
            f'viewBox="0 0 {width} {height}" font-family="{FONT}" role="img" aria-label="{escape(title)}">'
            f'<title>{escape(title)}</title>'
            f'<rect x="0.5" y="0.5" width="{width - 1}" height="{height - 1}" rx="8" fill="{SURFACE}" stroke="{RING}"/>'
            + "".join(body) + "</svg>\n")


def header(body, title, subtitle, x=24):
    body.append(text(x, 34, title, 16, INK, 600))
    for i, line in enumerate(subtitle if isinstance(subtitle, list) else [subtitle]):
        body.append(text(x, 56 + 18 * i, line, 13, INK2))


def legend(body, items, x, y):
    for label, color in items:
        body.append(f'<line x1="{x}" y1="{y - 4}" x2="{x + 16}" y2="{y - 4}" stroke="{color}" stroke-width="2" stroke-linecap="round"/>')
        body.append(text(x + 22, y, label, 12, INK2))
        x += 22 + text_width(label, 12) + 22
    return x


def legend_swatches(body, items, x, y):
    for label, color in items:
        body.append(f'<rect x="{x}" y="{y - 10}" width="12" height="12" rx="3" fill="{color}"/>')
        body.append(text(x + 18, y, label, 12, INK2))
        x += 18 + text_width(label, 12) + 22
    return x


def nice_ticks(lo, hi, step):
    lo, hi = math.floor(lo / step) * step, math.ceil(hi / step) * step
    return [lo + i * step for i in range(round((hi - lo) / step) + 1)]


def fmt_steps(v):
    if v == 0:
        return "0"
    return f"{v / 1e6:g}M" if v >= 1e6 else f"{v / 1e3:g}K"


def spread(targets, gap):
    """Positions for end labels at least `gap` apart, as close to their targets as possible."""
    order = sorted(range(len(targets)), key=lambda i: targets[i])
    pos = [targets[i] for i in order]
    for _ in range(50):
        moved = False
        for k in range(1, len(pos)):
            if pos[k] - pos[k - 1] < gap:
                mid = (pos[k] + pos[k - 1]) / 2
                pos[k - 1], pos[k] = mid - gap / 2, mid + gap / 2
                moved = True
        if not moved:
            break
    out = [0.0] * len(targets)
    for k, i in enumerate(order):
        out[i] = pos[k]
    return out


def line_panel(body, x0, y0, w, h, title, series, xmax, yticks, xticks, refs, fmt):
    """series: [(label, color, [(x, mean, low, high)])], drawn as a band and a line with its last value
    labelled at the right; refs: [(name, value)], dashed lines labelled at their right end."""
    px0, px1 = x0 + 40, x0 + w - 70
    py0, py1 = y0 + 18, y0 + h
    ylo, yhi = yticks[0], yticks[-1]

    def sx(v):
        return px0 + (px1 - px0) * v / xmax

    def sy(v):
        return py1 - (py1 - py0) * (v - ylo) / (yhi - ylo)

    if title:
        body.append(text(x0 + 40, y0 + 4, title, 13, INK, 600))
    for t in yticks:
        body.append(f'<line x1="{px0}" y1="{sy(t):.1f}" x2="{px1}" y2="{sy(t):.1f}" stroke="{GRID if t != ylo else AXIS}" stroke-width="1"/>')
        body.append(text(px0 - 8, sy(t) + 4, fmt(t), 12, INK2, anchor="end"))
    for t in xticks:
        body.append(text(sx(t), py1 + 18, fmt_steps(t), 12, INK2, anchor="middle"))
    for name, value in refs:
        body.append(f'<line x1="{px0}" y1="{sy(value):.1f}" x2="{px1}" y2="{sy(value):.1f}" stroke="{INK2}" stroke-width="1.5" stroke-dasharray="6 4"/>')
        body.append(text(px1 - 4, sy(value) - 5, f"{name} {fmt(value)}", 11, INK2, anchor="end"))
    for _, color, pts in series:  # bands under every line
        if len(pts) > 1 and pts[0][2] is not None:
            top = " ".join(f"{sx(x):.1f},{sy(hi):.1f}" for x, _, _, hi in pts)
            bottom = " ".join(f"{sx(x):.1f},{sy(lo):.1f}" for x, _, lo, _ in reversed(pts))
            body.append(f'<polygon points="{top} {bottom}" fill="{color}" fill-opacity="0.10"/>')
    ends = []
    for _, color, pts in series:
        d = " ".join(f"{sx(p[0]):.1f},{sy(p[1]):.1f}" for p in pts)
        body.append(f'<polyline points="{d}" fill="none" stroke="{color}" stroke-width="2" stroke-linejoin="round" stroke-linecap="round"/>')
        ends.append((sx(pts[-1][0]), sy(pts[-1][1]), color, fmt(pts[-1][1])))
    for (ex, ey, color, value), ty in zip(ends, spread([e[1] for e in ends], 15)):
        if abs(ty - ey) > 1:
            body.append(f'<line x1="{ex + 6:.1f}" y1="{ey:.1f}" x2="{px1 + 10:.1f}" y2="{ty:.1f}" stroke="{AXIS}" stroke-width="1"/>')
        body.append(f'<circle cx="{ex:.1f}" cy="{ey:.1f}" r="4" fill="{color}" stroke="{SURFACE}" stroke-width="2"/>')
        body.append(text(px1 + 14, ty + 4, value, 12, INK, 600))
    return sx, sy


def mean_band(rows, value):
    """Rows of one arm and measure, several seeds: (steps, mean, low, high) at every checkpoint version
    the seeds share, plus the seeds' final checkpoints."""
    by_seed = defaultdict(dict)
    for r in rows:
        by_seed[r["seed"]][r["version"]] = (r["env_steps"], value(r))
    seeds = sorted(by_seed)
    common = sorted(set.intersection(*(set(by_seed[s]) for s in seeds)))
    points = []
    for v in common:
        ys = [by_seed[s][v][1] for s in seeds]
        points.append((statistics.mean(by_seed[s][v][0] for s in seeds), statistics.mean(ys), min(ys), max(ys)))
    finals = [by_seed[s][max(by_seed[s])] for s in seeds]
    if any(max(by_seed[s]) not in common for s in seeds):
        ys = [f[1] for f in finals]
        points.append((statistics.mean(f[0] for f in finals), statistics.mean(ys), min(ys), max(ys)))
    return points


def learning_curves():
    rows = [r for r in jsonl("curves.jsonl") if "accuracy" in r]
    refs = {(r["game"], r["player"]): 100 * r["accuracy"] for r in jsonl("references.jsonl") if "accuracy" in r}
    W, H = 1000, 440
    body = []
    title = "Oracle move accuracy during training"
    header(body, title, "Held-out positions where the network's move keeps the solved result. "
                        "Line: mean of 3 seeds; band: lowest to highest seed.")
    legend(body, [(label, SERIES[i]) for i, (_, label) in enumerate(ARMS)], 24, 90)
    pw = (W - 48 - 40) / 2
    for k, (game, name) in enumerate([("tic_tac_toe", "Tic-tac-toe"), ("connect_four", "Connect Four")]):
        series, values = [], []
        for i, (arm, label) in enumerate(ARMS):
            points = mean_band([r for r in rows if r["game"] == game and r["arm"] == arm], lambda r: 100 * r["accuracy"])
            series.append((label, SERIES[i], points))
            values += [p[2] for p in points] + [p[3] for p in points]
        lines = []
        for player, label in (("random", "Random play"), ("reference", "Reference bot")):
            if (game, player) in refs:
                lines.append((label, refs[(game, player)]))
                values.append(refs[(game, player)])
        yticks = nice_ticks(min(values), max(values), 10)
        xmax = max(p[0] for s in series for p in s[2])
        x0 = 24 + k * (pw + 40)
        line_panel(body, x0, 116, pw, H - 116 - 56, name, series, xmax, yticks,
                   list(range(0, int(xmax) + 1, 250_000)), lines, lambda v: f"{v:.0f}%")
        body.append(text(x0 + 40 + (pw - 110) / 2, H - 14, "Environment steps", 12, INK2, anchor="middle"))
    return card(W, H, body, title)


def kuhn_curve():
    rows = [r for r in jsonl("curves.jsonl") if r["game"] == "kuhn_poker" and r["arm"] == "base"]
    uniform = next(r["exploitability"] for r in jsonl("references.jsonl") if r["game"] == "kuhn_poker")
    W, H = 720, 400
    body = []
    title = "Kuhn poker: exploitability during training"
    header(body, title, ["Chips per game a best response wins against the network; 0 is a Nash equilibrium.",
                         "Default recipe. Line: mean of 3 seeds; band: lowest to highest seed."])
    modes = [("greedy", "Greedy play (how evaluation plays)"), ("sampled", "Sampled play (how it trains)")]
    legend(body, [(label, SERIES[i]) for i, (_, label) in enumerate(modes)], 24, 108)
    series = [(label, SERIES[i], mean_band([r for r in rows if r["mode"] == mode], lambda r: r["exploitability"]))
              for i, (mode, label) in enumerate(modes)]
    xmax = max(p[0] for s in series for p in s[2])
    line_panel(body, 24, 132, W - 48, H - 132 - 56, "", series, xmax, [0.0, 0.1, 0.2, 0.3, 0.4, 0.5],
               list(range(0, int(xmax) + 1, 250_000)), [("Random play", uniform)], lambda v: f"{v:.2f}")
    body.append(text(24 + 40 + (W - 48 - 110) / 2, H - 14, "Environment steps", 12, INK2, anchor="middle"))
    return card(W, H, body, title)


def solitaire_curve():
    points = [(r["env_steps"], 100 * r["win_rate"], None, None) for r in jsonl("solitaire.jsonl")]
    final = load("solitaire-evaluation.json")
    W, H = 720, 380
    body = []
    title = "Solitaire: share of training games won"
    header(body, title, "Klondike, draw 1 and draw 3 mixed. Default recipe, one run (seed 1); "
                        "training games sample their moves from the policy.")
    reference = 100 * final["reference_bot"]["win_rate"]
    greedy = 100 * final["greedy"]["win_rate"]
    xmax = points[-1][0]
    yticks = nice_ticks(0, max([p[1] for p in points] + [reference]), 10)
    sx, sy = line_panel(body, 24, 90, W - 48, H - 90 - 56, "", [("win rate", SERIES[0], points)], xmax, yticks,
                        list(range(0, int(xmax) + 1, 500_000)), [("Reference bot", reference)], lambda v: f"{v:.0f}%")
    gx, gy = sx(xmax), sy(greedy)  # the final checkpoint, always playing its most likely move
    body.append(f'<circle cx="{gx:.1f}" cy="{gy:.1f}" r="4" fill="{SURFACE}" stroke="{INK2}" stroke-width="2"/>')
    body.append(text(gx - 10, gy + 4, f"Final checkpoint, most likely move only: {greedy:.1f}%", 12, INK, 600, anchor="end"))
    body.append(text(24 + 40 + (W - 48 - 110) / 2, H - 14, "Environment steps", 12, INK2, anchor="middle"))
    return card(W, H, body, title)


def smooth(values, k):
    return [sum(values[max(0, i - k + 1): i + 1]) / len(values[max(0, i - k + 1): i + 1]) for i in range(len(values))]


def utilization():
    """CPU and GPU busy over two Hextrade updates, one panel per device setup, collection shaded."""
    runs = {r["setup"]: r for r in jsonl("utilization.jsonl") if r["game"] == "hextrade"}
    setups = [(key, name) for key, name in (("cpu", "CPU only"), ("split", "Learner on the GPU"),
                                            ("gpu", "Learner and actors on the GPU")) if key in runs]
    W, ph, gap, top = 1000, 130, 62, 128
    H = top + len(setups) * (ph + gap) + 6
    body = []
    title = "CPU and GPU use while training Hextrade"
    header(body, title, "Two updates of the default config from a cold start, sampled every 0.25 s "
                        "(1 s moving average). Background evaluation off.")
    x = legend(body, [("CPU busy, all 16 threads", SERIES[0]), ("GPU busy", SERIES[1])], 24, 100)
    body.append(f'<rect x="{x}" y="90" width="16" height="12" rx="3" fill="{SHADE}"/>')
    body.append(text(x + 22, 100, "Actors collecting games (unshaded: learner updating)", 12, INK2))
    xmax = max(r["samples"][-1]["t"] for r in runs.values())
    px0, px1 = 64, W - 24
    sx = lambda v: px0 + (px1 - px0) * v / xmax
    for k, (key, name) in enumerate(setups):
        r = runs[key]
        y0 = top + k * (ph + gap)
        py0, py1 = y0 + 18, y0 + 18 + ph
        def sy(v, py0=py0, py1=py1):
            return py1 - (py1 - py0) * v / 100

        body.append(text(px0, y0 + 6, name, 13, INK, 600))
        body.append(text(px0 + text_width(name, 13) + 14, y0 + 6,
                         f"{r['wall_s']:.0f} s; mean CPU {r['cpu_mean']:.0f}%, mean GPU {r['gpu_mean']:.0f}%", 12, INK2))
        for u in r["per_update"]:
            learn = u["end_t"] - (u.get("t_publish") or 0) - u["t_ppo"]
            body.append(f'<rect x="{sx(learn - u["t_collect"]):.1f}" y="{py0}" width="{sx(learn) - sx(learn - u["t_collect"]):.1f}" height="{ph}" fill="{SHADE}"/>')
        for t in (0, 50, 100):
            body.append(f'<line x1="{px0}" y1="{sy(t):.1f}" x2="{px1}" y2="{sy(t):.1f}" stroke="{GRID if t else AXIS}" stroke-width="1"/>')
            body.append(text(px0 - 8, sy(t) + 4, f"{t}%", 12, INK2, anchor="end"))
        times = [s["t"] for s in r["samples"]]
        for field, color in (("cpu", SERIES[0]), ("gpu", SERIES[1])):
            ys = smooth([s[field] for s in r["samples"]], 4)
            d = " ".join(f"{sx(t):.1f},{sy(min(100, y)):.1f}" for t, y in zip(times, ys))
            body.append(f'<polyline points="{d}" fill="none" stroke="{color}" stroke-width="1.5" stroke-linejoin="round"/>')
        for t in range(0, int(xmax) + 1, 30):
            body.append(text(sx(t), py1 + 17, f"{t} s", 12, INK2, anchor="middle"))
    return card(W, H, body, title)


def time_split():
    """100% bars: where an update's wall time goes, per game, in display order."""
    data = load("time-split.json")
    parts = data["parts"]
    colors = SERIES[: len(parts) - 1] + [OTHER]
    games = data["rows"]
    W, bar, gapy, top = 900, 18, 12, 112
    H = top + len(games) * (bar + gapy) + 40
    body = []
    header(body, data["title"], data["subtitle"])
    legend_swatches(body, list(zip(parts, colors)), 24, 92)
    px0, px1 = 150, W - 120
    for i, g in enumerate(games):
        y = top + i * (bar + gapy)
        body.append(text(px0 - 10, y + bar / 2 + 4, g["label"], 12, INK, anchor="end"))
        x = px0
        total = sum(g["parts"][p] for p in parts)
        for p, color in zip(parts, colors):
            w = (px1 - px0) * g["parts"][p] / total
            if w <= 0:
                continue
            body.append(f'<rect x="{x:.1f}" y="{y}" width="{max(0.5, w - 2):.1f}" height="{bar}" fill="{color}"/>')
            share = 100 * g["parts"][p] / total
            label = f"{share:.0f}%"
            if share >= 8 and text_width(label, 11) + 8 < w - 2:
                ink = "#0b0b0b" if color in (SERIES[3], OTHER) else "#ffffff"
                body.append(text(x + (w - 2) / 2, y + bar / 2 + 4, label, 11, ink, 600, anchor="middle"))
            x += w
        body.append(text(px1 + 10, y + bar / 2 + 4, g["note"], 12, INK2))
    body.append(text(px0, H - 14, data["footer"], 12, INK2))
    return card(W, H, body, data["title"])


def gpu_speedup():
    """Grouped horizontal bars: speedup over the CPU per game and epoch count, sorted for display."""
    data = load("gpu-speedup.json")
    names, rows = data["series"], data["rows"]
    W, bar, inner, gapy, top = 900, 14, 2, 14, 112
    H = top + len(rows) * (len(names) * bar + inner + gapy) + 44
    body = []
    header(body, data["title"], data["subtitle"])
    legend_swatches(body, list(zip(names, SERIES)), 24, 92)
    px0, px1 = 150, W - 80
    vmax = math.ceil(2 * max(v for r in rows for v in r["values"])) / 2
    sx = lambda v: px0 + (px1 - px0) * v / vmax
    for t in range(int(vmax) + 1):
        body.append(f'<line x1="{sx(t):.1f}" y1="{top - 6}" x2="{sx(t):.1f}" y2="{H - 40}" stroke="{GRID if t else AXIS}" stroke-width="1"/>')
        body.append(text(sx(t), H - 24, f"{t}×", 12, INK2, anchor="middle"))
    labels = []
    for i, r in enumerate(rows):
        y = top + i * (len(names) * bar + inner + gapy)
        body.append(text(px0 - 10, y + bar + 4, r["label"], 12, INK, anchor="end"))
        for j, v in enumerate(r["values"]):
            yy = y + j * (bar + inner)
            w = sx(v) - px0
            body.append(f'<path d="M{px0},{yy} h{w - 4:.1f} a4,4 0 0 1 4,4 v{bar - 8} a4,4 0 0 1 -4,4 h{-(w - 4):.1f} z" fill="{SERIES[j]}"/>')
            value = f"{v:.2f}×"
            labels.append(f'<rect x="{sx(v) + 3:.1f}" y="{yy:.1f}" width="{text_width(value, 11) + 6:.1f}" height="{bar}" fill="{SURFACE}"/>')
            labels.append(text(sx(v) + 6, yy + bar / 2 + 4, value, 11, INK))
    x1 = sx(1)
    body.append(f'<line x1="{x1:.1f}" y1="{top - 10}" x2="{x1:.1f}" y2="{H - 40}" stroke="{INK2}" stroke-width="1.5" stroke-dasharray="6 4"/>')
    body.append(text(x1 + 4, top - 14, "CPU 1×", 11, INK2))
    body.extend(labels)  # value labels last, on white, so the reference line never crosses them
    return card(W, H, body, data["title"])


FIGURES = {"learning-curves": learning_curves, "kuhn-curve": kuhn_curve, "solitaire-curve": solitaire_curve,
           "utilization": utilization, "time-split": time_split, "gpu-speedup": gpu_speedup}


def main():
    p = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    p.add_argument("figures", nargs="*", metavar="FIGURE", help=f"one of {', '.join(FIGURES)} (default: all)")
    p.add_argument("--out", type=Path, default=IMAGES, help="output directory (default: docs/images)")
    a = p.parse_args()
    unknown = sorted(set(a.figures) - set(FIGURES))
    if unknown:
        p.error(f"unknown figure: {', '.join(unknown)}")
    for name in a.figures or FIGURES:
        path = a.out / f"{name}.svg"
        path.write_text(FIGURES[name]())
        print(path)


if __name__ == "__main__":
    main()
