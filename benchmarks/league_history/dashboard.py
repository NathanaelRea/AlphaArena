"""Training quality dashboard: a summary of the store as JSON, Markdown and one self-contained HTML page.

The page uses inline SVG and a few lines of inline JavaScript for tooltips: no network, no dependencies.
"""

from __future__ import annotations

import html
import json
import math
import time
from typing import Any

from .history import History, opponent_key
from .manifest import Manifest
from .store import Store, roster_id

# --- summary -----------------------------------------------------------------------------------


def _eval_view(data: dict[str, Any]) -> dict[str, Any]:
    games = data.get("games") or 0
    return {
        "score": data.get("score"),
        "score_ci95": data.get("score_ci95"),
        "win_rate": data.get("win_rate"),
        "win_ci95": data.get("ci95"),
        "games": games,
        "errors": data.get("errors"),
        "fair_share": data.get("fair_share"),
        "by_seat": data.get("by_seat") or {},
        "latency_ms": data.get("latency_ms"),
        "p95_ms": data.get("p95_ms"),
        "parameters": data.get("parameters"),
        "mean_steps": data.get("mean_steps"),
        # Wall time of the whole evaluation per game: simulator plus every seat's decisions.
        "eval_ms_per_game": 1000.0 * data["elapsed_s"] / games if games and data.get("elapsed_s") else None,
    }


def summarize(manifest: Manifest, store: Store, pending: int | None = None) -> dict[str, Any]:
    history = History(store.events())
    ratings = history.ratings()
    regressions = history.regressions()
    champion = history.champion_id()
    keys = [opponent_key(o) for o in manifest.eval_opponents()]
    players: list[dict[str, Any]] = []
    game = None

    def add(player: str, kind: str, label: str, event: dict[str, Any] | None, extra: dict[str, Any]) -> None:
        nonlocal game
        rating = ratings.get(player, {})
        evals = {k: _eval_view(v) for k, v in (event["evals"] if event else {}).items()}
        for data in (event["evals"] if event else {}).values():
            game = game or data.get("game")
        primary = evals.get(opponent_key(manifest.primary_opponent()), {})
        players.append({
            "id": player, "kind": kind, "label": label, **extra,
            "elo": rating.get("elo"), "elo_ci95": rating.get("ci95"), "elo_se": rating.get("se"),
            "elo_stale": rating.get("stale", False), "rank": rating.get("rank"),
            "league_score": rating.get("score"), "league_games": rating.get("games"),
            "league_by_seat": rating.get("by_seat") or {}, "worst_opponent": rating.get("worst_opponent"),
            "worst_score": rating.get("worst_score"), "evals": evals,
            "latency_ms": primary.get("latency_ms"), "p95_ms": primary.get("p95_ms"),
            "parameters": primary.get("parameters"),
            "champion": player == champion,
            "regression": (regressions.get(player) or {}).get("status"),
        })  # fmt: skip

    roster_evals = history.roster_evals()
    for pin in history.epoch_event["roster"] if history.epoch_event else []:
        player = roster_id(pin["label"])
        add(player, "roster", pin["label"], roster_evals.get(player),
            {"spec": pin["spec"], "sha256": pin["sha256"], "run": None, "version": None, "cost": None})  # fmt: skip
    for event in sorted(history.evaluated().values(), key=lambda e: (e["run"], e["version"])):
        add(event["player"], "checkpoint", event["player"], event,
            {"run": event["run"], "version": event["version"], "cost": event["cost"],
             "sha256": event["checkpoint"]["sha256"], "archive": event["checkpoint"]["path"],
             "evaluated": event["time"]})  # fmt: skip
    league = history.latest_league()
    return {
        "league_id": manifest.league_id,
        "game": game,
        "config": manifest.config,
        "set": list(manifest.set),
        "settings": list(manifest.settings),
        "epoch": history.epoch,
        "fingerprint": history.epoch_event["fingerprint"] if history.epoch_event else None,
        "generated": time.time(),
        "opponents": keys,
        "primary_opponent": opponent_key(manifest.primary_opponent()),
        "eval_games": manifest.eval_games,
        "champion": champion,
        "pending": pending,
        "players": players,
        "league": {k: league.get(k) for k in ("seq", "time", "anchor", "seats", "tables", "games", "errors",
                                               "bootstrap", "elapsed_s", "players")} if league else None,
        "pairwise": league["pairwise"] if league else [],
        "forgetting": league["forgetting"] if league else [],
        "promotions": history.of("promotion"),
        "regressions": list(regressions.values()),
        "events": len(history.all),
        "other_epoch_events": len(history.all) - len(history.current),
    }  # fmt: skip


# --- formatting --------------------------------------------------------------------------------


def num(value: Any, digits: int = 3) -> str:
    if value is None or (isinstance(value, float) and math.isnan(value)):
        return "–"
    return f"{value:.{digits}f}"


def whole(value: Any) -> str:
    return "–" if value is None else f"{int(round(value)):,}"


def interval(pair: Any, digits: int = 3) -> str:
    if not pair or pair[0] is None or pair[1] is None:
        return ""
    return f"[{pair[0]:.{digits}f}, {pair[1]:.{digits}f}]"


def duration(seconds: Any) -> str:
    if seconds is None:
        return "–"
    if seconds >= 7200:
        return f"{seconds / 3600:.1f} h"
    if seconds >= 120:
        return f"{seconds / 60:.1f} min"
    return f"{seconds:.0f} s"


def compact(value: float) -> str:
    magnitude = abs(value)
    for limit, suffix in ((1e9, "B"), (1e6, "M"), (1e4, "K")):
        if magnitude >= limit:
            scaled = value / (limit if suffix != "K" else 1e3)
            return f"{scaled:.1f}".rstrip("0").rstrip(".") + suffix
    if magnitude >= 100 or value == int(value):
        return f"{value:,.0f}"
    return f"{value:.2f}".rstrip("0").rstrip(".") if magnitude >= 1 else f"{value:.3g}"


def ticks(low: float, high: float, count: int = 5) -> list[float]:
    if not math.isfinite(low) or not math.isfinite(high):
        return [0.0]
    if high <= low:
        high = low + (abs(low) or 1.0)
    raw = (high - low) / max(1, count)
    power = 10 ** math.floor(math.log10(raw))
    step = next(s * power for s in (1, 2, 5, 10) if s * power >= raw)
    first = math.floor(low / step) * step
    out = []
    value = first
    while value <= high + step * 0.5:
        if value >= low - step * 1e-9:
            out.append(round(value, 10))
        value += step
    return out or [low]


# --- SVG ---------------------------------------------------------------------------------------

W, H = 520, 280
LEFT, RIGHT, TOP, BOTTOM = 52, 86, 14, 40
SERIES = 8


def _color(index: int) -> str:
    return f"var(--s{index + 1})" if index < SERIES else "var(--muted)"


def chart(title: str, series: list[dict[str, Any]], x_label: str, y_label: str,
          refs: list[dict[str, Any]] | None = None, connect: bool = True) -> str:  # fmt: skip
    """A line or scatter chart. series: [{name, color, points: [{x, y, lo, hi, tip, star}]}];
    refs: horizontal reference lines [{y, name}]."""
    refs = refs or []
    points = [p for s in series for p in s["points"] if p["x"] is not None and p["y"] is not None]
    if not points:
        return f'<figure class="chart"><figcaption>{html.escape(title)}</figcaption><p class="empty">No data yet.</p></figure>'
    xs = [p["x"] for p in points]
    ys = [v for p in points for v in (p["y"], p.get("lo"), p.get("hi")) if v is not None] + [r["y"] for r in refs]
    x_ticks = ticks(min(xs), max(xs))
    y_ticks = ticks(min(ys), max(ys))
    x0, x1 = min(x_ticks[0], min(xs)), max(x_ticks[-1], max(xs))
    y0, y1 = min(y_ticks[0], min(ys)), max(y_ticks[-1], max(ys))
    x1 = x1 if x1 > x0 else x0 + 1
    y1 = y1 if y1 > y0 else y0 + 1

    def px(x: float) -> float:
        return LEFT + (x - x0) / (x1 - x0) * (W - LEFT - RIGHT)

    def py(y: float) -> float:
        return H - BOTTOM - (y - y0) / (y1 - y0) * (H - TOP - BOTTOM)

    out = [f'<svg viewBox="0 0 {W} {H}" role="img" aria-label="{html.escape(title)}">']
    for tick in y_ticks:
        out.append(f'<line class="grid" x1="{LEFT}" x2="{W - RIGHT}" y1="{py(tick):.1f}" y2="{py(tick):.1f}"/>')
        out.append(f'<text class="tick" x="{LEFT - 6}" y="{py(tick) + 3.5:.1f}" text-anchor="end">{compact(tick)}</text>')
    for tick in x_ticks:
        out.append(f'<text class="tick" x="{px(tick):.1f}" y="{H - BOTTOM + 15}" text-anchor="middle">{compact(tick)}</text>')
    out.append(f'<line class="axis" x1="{LEFT}" x2="{W - RIGHT}" y1="{H - BOTTOM}" y2="{H - BOTTOM}"/>')
    out.append(f'<text class="label" x="{(LEFT + W - RIGHT) / 2:.0f}" y="{H - 6}" text-anchor="middle">{html.escape(x_label)}</text>')
    out.append(f'<text class="label" transform="translate(12 {(TOP + H - BOTTOM) / 2:.0f}) rotate(-90)" text-anchor="middle">{html.escape(y_label)}</text>')
    used: list[float] = []

    def place(y: float) -> float:
        """Keep right-edge labels from overlapping."""
        for _ in range(12):
            clash = next((u for u in used if abs(u - y) < 11), None)
            if clash is None:
                break
            y = clash + 11 if y >= clash else clash - 11
        used.append(y)
        return y

    for ref in refs:
        y = py(ref["y"])
        tip = html.escape(f"{ref['name']}: {num(ref['y'], 2)}", quote=True)
        out.append(f'<line class="ref" x1="{LEFT}" x2="{W - RIGHT}" y1="{y:.1f}" y2="{y:.1f}" data-tip="{tip}"/>')
        out.append(f'<text class="reflabel" x="{W - RIGHT + 5}" y="{place(y) + 3.5:.1f}">{html.escape(ref["name"][:13])}</text>')
    for item in series:
        color = _color(item["color"])
        shown = sorted((p for p in item["points"] if p["x"] is not None and p["y"] is not None), key=lambda p: p["x"])
        if connect and len(shown) > 1:
            path = " ".join(f"{'M' if i == 0 else 'L'}{px(p['x']):.1f} {py(p['y']):.1f}" for i, p in enumerate(shown))
            out.append(f'<path class="line" d="{path}" stroke="{color}"/>')
        for p in shown:
            if p.get("lo") is not None and p.get("hi") is not None:
                out.append(f'<line class="whisker" x1="{px(p["x"]):.1f}" x2="{px(p["x"]):.1f}" y1="{py(p["lo"]):.1f}" y2="{py(p["hi"]):.1f}" stroke="{color}"/>')
        for p in shown:
            tip = html.escape(p.get("tip", ""), quote=True)
            cx, cy = px(p["x"]), py(p["y"])
            if p.get("star"):
                out.append(f'<circle class="halo" cx="{cx:.1f}" cy="{cy:.1f}" r="8" stroke="{color}"/>')
            out.append(f'<circle class="dot" cx="{cx:.1f}" cy="{cy:.1f}" r="4.5" fill="{color}"/>')
            out.append(f'<circle class="hit" cx="{cx:.1f}" cy="{cy:.1f}" r="11" data-tip="{tip}"/>')
    out.append("</svg>")
    legend = ""
    if len(series) > 1:
        legend = '<div class="legend">' + "".join(
            f'<span><i style="background:{_color(s["color"])}"></i>{html.escape(s["name"])}</span>' for s in series
        ) + "</div>"  # fmt: skip
    return f'<figure class="chart"><figcaption>{html.escape(title)}</figcaption>{legend}{"".join(out)}</figure>'


# --- HTML --------------------------------------------------------------------------------------

STYLE = """
:root{color-scheme:light;--bg:#f7f7f5;--surface:#ffffff;--text:#191919;--muted:#666666;--line:#e4e4e0;
--s1:#257de0;--s2:#f47230;--s3:#00b894;--s4:#f2a600;--s5:#ee7fac;--s6:#008a17;--s7:#6a4ce2;--s8:#ec4647;
--good:#0a7d28;--warn:#a85d00;--bad:#c9281c}
@media (prefers-color-scheme:dark){:root:not([data-theme="light"]){color-scheme:dark;--bg:#111111;--surface:#191919;
--text:#efefef;--muted:#9c9c9c;--line:#333333;--s1:#338ced;--s2:#e76624;--s3:#00a888;--s4:#d28e05;--s5:#e24d8b;
--s6:#0aac23;--s7:#9887ef;--s8:#eb6263;--good:#35c05a;--warn:#e0a13a;--bad:#f0655a}}
:root[data-theme="dark"]{color-scheme:dark;--bg:#111111;--surface:#191919;--text:#efefef;--muted:#9c9c9c;--line:#333333;
--s1:#338ced;--s2:#e76624;--s3:#00a888;--s4:#d28e05;--s5:#e24d8b;--s6:#0aac23;--s7:#9887ef;--s8:#eb6263;
--good:#35c05a;--warn:#e0a13a;--bad:#f0655a}
*{box-sizing:border-box}body{margin:0;background:var(--bg);color:var(--text);
font:14px/1.45 system-ui,-apple-system,"Segoe UI",sans-serif}
main{max-width:1180px;margin:0 auto;padding:24px 16px 64px}h1{font-size:22px;margin:0 0 4px}
h2{font-size:18px;margin:40px 0 4px;padding-top:16px;border-top:1px solid var(--line)}
h3{font-size:14px;margin:28px 0 8px}p{margin:4px 0 12px}.muted,.empty{color:var(--muted)}
nav{display:flex;flex-wrap:wrap;gap:8px;margin:12px 0}nav a{padding:4px 10px;border:1px solid var(--line);
border-radius:999px;color:var(--text);text-decoration:none;background:var(--surface)}
.tiles{display:grid;grid-template-columns:repeat(auto-fit,minmax(170px,1fr));gap:12px;margin:16px 0}
.tile{background:var(--surface);border:1px solid var(--line);border-radius:10px;padding:12px 14px}
.tile b{display:block;font-size:20px;font-weight:600;overflow-wrap:anywhere}.tile span{color:var(--muted);font-size:12px}
.tile small{display:block;color:var(--muted)}
.charts{display:grid;grid-template-columns:repeat(auto-fit,minmax(min(100%,420px),1fr));gap:12px}
.chart{margin:0;background:var(--surface);border:1px solid var(--line);border-radius:10px;padding:12px}
.chart figcaption{font-weight:600;margin-bottom:6px}.chart svg{width:100%;height:auto;display:block}
.grid{stroke:var(--line);stroke-width:1}.axis{stroke:var(--muted);stroke-width:1}
.tick,.label,.reflabel{fill:var(--muted);font-size:11px}.label{font-size:12px}
.ref{stroke:var(--muted);stroke-width:1.5;stroke-dasharray:6 4}.line{fill:none;stroke-width:2;stroke-linejoin:round;stroke-linecap:round}
.whisker{stroke-width:1.5;opacity:.55}.dot{stroke:var(--surface);stroke-width:2}.halo{fill:none;stroke-width:1.5}
.hit{fill:transparent;cursor:default}.legend{display:flex;flex-wrap:wrap;gap:4px 14px;font-size:12px;margin-bottom:4px}
.legend i{display:inline-block;width:10px;height:10px;border-radius:50%;margin-right:5px}
.scroll{overflow-x:auto;background:var(--surface);border:1px solid var(--line);border-radius:10px}
table{border-collapse:collapse;width:100%;font-size:13px}th,td{padding:6px 10px;text-align:right;white-space:nowrap;
border-bottom:1px solid var(--line)}th{color:var(--muted);font-weight:600}th:first-child,td:first-child,td.l,th.l{text-align:left}
tr:last-child td{border-bottom:0}td small{color:var(--muted)}
.badge{display:inline-block;border:1px solid var(--line);border-radius:999px;padding:0 7px;font-size:12px;margin-left:4px}
.badge i{font-style:normal;margin-right:3px}.good i{color:var(--good)}.warn i{color:var(--warn)}.bad i{color:var(--bad)}
#tip{position:fixed;pointer-events:none;background:var(--text);color:var(--bg);padding:6px 9px;border-radius:6px;
font-size:12px;white-space:pre;display:none;z-index:9;max-width:340px}
code{font-family:ui-monospace,Menlo,monospace;font-size:12px}
"""

SCRIPT = """
const tip=document.getElementById('tip');
document.addEventListener('mousemove',e=>{const t=e.target.closest('[data-tip]');
if(!t||!t.dataset.tip){tip.style.display='none';return}
tip.textContent=t.dataset.tip;tip.style.display='block';
const w=tip.offsetWidth,h=tip.offsetHeight;
tip.style.left=Math.max(4,Math.min(window.innerWidth-w-4,e.clientX+12))+'px';
tip.style.top=Math.max(4,e.clientY-h-10)+'px'});
"""

BADGES = {
    "ok": ("good", "✓", "ok"),
    "suspect": ("warn", "▲", "suspect"),
    "regressed": ("bad", "✖", "regressed"),
    "unknown": ("", "?", "too few games"),
    "promoted": ("good", "★", "promoted"),
    "seeded": ("good", "★", "seeded"),
    "rejected": ("", "–", "rejected"),
    "undecided": ("", "?", "undecided"),
    "blocked": ("bad", "✖", "blocked"),
    "skipped": ("", "–", "skipped"),
}


def badge(status: str | None) -> str:
    if not status:
        return ""
    css, icon, text = BADGES.get(status, ("", "", status))
    return f'<span class="badge {css}"><i>{icon}</i>{html.escape(text)}</span>'


def table(headers: list[str], rows: list[list[str]], left: tuple[int, ...] = ()) -> str:
    if not rows:
        return '<p class="empty">Nothing recorded yet.</p>'
    head = "".join(f'<th class="{"l" if i in left else ""}">{h}</th>' for i, h in enumerate(headers))
    body = "".join(
        "<tr>" + "".join(f'<td class="{"l" if i in left else ""}">{cell}</td>' for i, cell in enumerate(row)) + "</tr>"
        for row in rows
    )
    return f'<div class="scroll"><table><thead><tr>{head}</tr></thead><tbody>{body}</tbody></table></div>'


def _strength(player: dict[str, Any], summary: dict[str, Any], measure: str) -> tuple[Any, Any, Any]:
    if measure == "elo":
        pair = player["elo_ci95"] or [None, None]
        return player["elo"], pair[0], pair[1]
    data = player["evals"].get(measure, {})
    pair = data.get("score_ci95") or [None, None]
    return data.get("score"), pair[0], pair[1]


def _tip(player: dict[str, Any], summary: dict[str, Any]) -> str:
    lines = [player["id"] + ("  ★ champion" if player["champion"] else "")]
    if player["elo"] is not None:
        lines.append(f"Elo {num(player['elo'], 0)} {interval(player['elo_ci95'], 0)}" + (" (earlier fit)" if player["elo_stale"] else ""))
    for key, data in player["evals"].items():
        lines.append(f"score vs {key}: {num(data['score'])} {interval(data['score_ci95'])}")
    cost = player.get("cost") or {}
    if cost:
        lines.append(f"update {cost.get('update')}, {whole(cost.get('env_steps'))} env steps, {duration(cost.get('train_seconds'))}")
    if player["latency_ms"] is not None:
        lines.append(f"{num(player['latency_ms'])} ms/decision (p95 {num(player['p95_ms'])})")
    return "\n".join(lines)


def _series(summary: dict[str, Any], x_of, measure: str) -> list[dict[str, Any]]:
    runs: dict[str, dict[str, Any]] = {}
    for player in summary["players"]:
        if player["kind"] != "checkpoint":
            continue
        y, low, high = _strength(player, summary, measure)
        item = runs.setdefault(player["run"], {"name": player["run"], "color": len(runs), "points": []})
        item["points"].append({"x": x_of(player), "y": y, "lo": low, "hi": high, "tip": _tip(player, summary),
                               "star": player["champion"]})  # fmt: skip
    return list(runs.values())


def _refs(summary: dict[str, Any], measure: str) -> list[dict[str, Any]]:
    refs = []
    for player in summary["players"]:
        if player["kind"] == "roster":
            y = _strength(player, summary, measure)[0]
            if y is not None:
                refs.append({"y": y, "name": player["label"]})
    return refs


def render_league(summary: dict[str, Any]) -> str:
    s = summary
    anchor = html.escape(s["league_id"], quote=True)
    out = [f'<section id="{anchor}"><h2>{html.escape(s["game"] or s["league_id"])} <small class="muted">· {html.escape(s["league_id"])}</small></h2>']
    league = s["league"] or {}
    sets = f' with <code>{html.escape(" ".join(s["set"]))}</code>' if s["set"] else ""
    out.append(
        f'<p class="muted">Config <code>{html.escape(s["config"])}</code>{sets}. Epoch {s["epoch"]}, '
        f'{s["eval_games"]} validation games per scheduled evaluation. Intervals are 95%.</p>'
    )
    checkpoints = [p for p in s["players"] if p["kind"] == "checkpoint"]
    champion = next((p for p in s["players"] if p["champion"]), None)
    primary = s["primary_opponent"]
    flagged = [p for p in checkpoints if p["regression"] in ("regressed", "suspect")]
    tiles = [
        ("Champion", html.escape(champion["id"]) if champion else "none",
         f"Elo {num(champion['elo'], 0)} {interval(champion['elo_ci95'], 0)}" if champion and champion["elo"] is not None else ""),
        ("Checkpoints evaluated", str(len(checkpoints)),
         f"{s['pending']} waiting" if s.get("pending") else f"{len({p['run'] for p in checkpoints})} run(s)"),
        ("Roster", str(len(s["players"]) - len(checkpoints)), f"anchor {html.escape(str(league.get('anchor') or '–'))}"),
        ("Regression flags", str(len(flagged)),
         ", ".join(html.escape(p["id"]) for p in flagged[:3]) or "none on the latest checks"),
        ("Last league fit", f"{whole(league.get('games'))} games" if league else "–",
         f"{league.get('tables')} table(s), {duration(league.get('elapsed_s'))}" if league else ""),
    ]  # fmt: skip
    out.append('<div class="tiles">' + "".join(
        f'<div class="tile"><span>{name}</span><b>{value}</b><small>{note}</small></div>' for name, value, note in tiles
    ) + "</div>")  # fmt: skip

    rated = any(p["elo"] is not None for p in checkpoints)
    measure = "elo" if rated else primary
    y_label = "Elo (anchor = 0)" if rated else f"Mean score vs {primary}"
    has_steps = any((p.get("cost") or {}).get("env_steps") is not None for p in checkpoints)
    longest = max(((p.get("cost") or {}).get("train_seconds") or 0 for p in checkpoints), default=0)
    unit, scale = ("hours", 3600.0) if longest >= 7200 else ("minutes", 60.0) if longest >= 120 else ("seconds", 1.0)
    charts = []
    if has_steps:
        charts.append(chart("Strength by environment steps", _series(s, lambda p: (p["cost"] or {}).get("env_steps"), measure),
                            "Environment steps", y_label, _refs(s, measure)))  # fmt: skip
        charts.append(chart("Strength by training time",
                            _series(s, lambda p: None if (p["cost"] or {}).get("train_seconds") is None else p["cost"]["train_seconds"] / scale, measure),
                            f"Training wall time ({unit})", y_label, _refs(s, measure)))  # fmt: skip
    else:
        charts.append(chart("Strength by update", _series(s, lambda p: p["version"], measure), "Update", y_label,
                            _refs(s, measure)))  # fmt: skip
    for key in s["opponents"]:
        x_of = (lambda p: (p["cost"] or {}).get("env_steps")) if has_steps else (lambda p: p["version"])
        fair = next((p["evals"][key]["fair_share"] for p in s["players"] if key in p["evals"] and p["evals"][key].get("fair_share")), None)
        refs = [{"y": fair, "name": "fair share"}] if fair and fair < 1 else []
        name = "Scheduled score" if key == "solo" else f"Scheduled score vs {key}"
        charts.append(chart(name, _series(s, x_of, key), "Environment steps" if has_steps else "Update", "Mean score", refs))
    charts.append(chart("Strength by inference cost", _series(s, lambda p: p["latency_ms"], measure),
                        "Mean latency per decision (ms, batch 1)", y_label, connect=False))  # fmt: skip
    out.append('<div class="charts">' + "".join(charts) + "</div>")

    def by_rank(player: dict[str, Any]) -> tuple[int, float]:
        return (0, player["rank"]) if player["rank"] is not None else (1, 0)

    rows = []
    for p in sorted(s["players"], key=by_rank):
        cost = p.get("cost") or {}
        cells = [
            whole(p["rank"]),
            html.escape(p["id"]) + (badge("promoted").replace("promoted", "champion") if p["champion"] else "") + badge(p["regression"]),
            whole(cost.get("update")), whole(cost.get("env_steps")), duration(cost.get("train_seconds")),
            f"{num(p['elo'], 0)} <small>{interval(p['elo_ci95'], 0)}{' earlier fit' if p['elo_stale'] else ''}</small>",
            num(p["league_score"]),
        ]  # fmt: skip
        for key in s["opponents"]:
            data = p["evals"].get(key, {})
            cells.append(f"{num(data.get('score'))} <small>{interval(data.get('score_ci95'))}</small>")
        cells += [num(p["latency_ms"]), num(p["p95_ms"]), whole(p["parameters"]),
                  num((p["evals"].get(primary) or {}).get("eval_ms_per_game"), 1)]  # fmt: skip
        rows.append(cells)
    headers = ["Rank", "Player", "Update", "Env steps", "Train time", "Elo", "League score"]
    headers += ["Score" if k == "solo" else f"Score vs {html.escape(k)}" for k in s["opponents"]]
    headers += ["ms / decision", "p95 ms", "Parameters", "Eval ms / game"]
    out.append("<h3>Leaderboard, training cost and inference cost</h3>" + table(headers, rows, (1,)))

    seat_names = sorted({seat for p in s["players"] for seat in p["league_by_seat"]})
    if seat_names:
        rows = []
        for p in sorted(s["players"], key=by_rank):
            if not p["league_by_seat"]:
                continue
            cells = [html.escape(p["id"])]
            cells += [num((p["league_by_seat"].get(seat) or {}).get("score")) for seat in seat_names]
            for key in s["opponents"]:
                seats = p["evals"].get(key, {}).get("by_seat") or {}
                cells += [num((seats.get(seat) or {}).get("score")) for seat in seat_names]
            rows.append(cells)
        headers = ["Player"] + [f"League {html.escape(n)}" for n in seat_names]
        headers += [f"vs {html.escape(k)} {html.escape(n)}" for k in s["opponents"] for n in seat_names]
        out.append("<h3>Mean score by seat</h3>" + table(headers, rows, (0,)))

    rows = []
    for event in reversed(s["promotions"]):
        paired = event.get("paired") or {}
        sprt = event.get("sprt") or {}
        rows.append([
            time.strftime("%Y-%m-%d %H:%M", time.localtime(event["time"])), html.escape(event["candidate"]),
            html.escape(event.get("champion_before") or "–"), badge(event["decision"]),
            f"{num(paired.get('diff'))} <small>{interval(paired.get('ci95'))}</small>", whole(paired.get("n")),
            num(sprt.get("llr"), 2), html.escape(event.get("reason", "")),
        ])  # fmt: skip
    out.append("<h3>Champion promotions (paired games on seeds held back from scheduled evaluation)</h3>" + table(
        ["When", "Candidate", "Champion before", "Decision", "Score difference", "Pairs", "LLR", "Reason"], rows, (1, 2, 7)))  # fmt: skip

    rows = []
    for event in sorted(s["regressions"], key=lambda e: -e["seq"]):
        for check in event["checks"]:
            if check["seat"] is not None and check["status"] in ("ok", "unknown"):
                continue
            rows.append([
                html.escape(event["player"]), html.escape(check["against"]),
                "champion" if check["kind"] == "champion" else "previous checkpoint", html.escape(check["opponent"]),
                "all" if check["seat"] is None else str(check["seat"]), badge(check["status"]),
                f"{num(check['diff'])} <small>{interval(check['ci95'])}</small>", whole(check["n"]),
            ])  # fmt: skip
    out.append("<h3>Regression checks (paired on scheduled seeds; per-seat rows only when flagged)</h3>" + table(
        ["Checkpoint", "Against", "Baseline", "Opponent", "Seat", "Status", "Score difference", "Pairs"], rows, (0, 1, 2, 3)))  # fmt: skip

    if s["forgetting"]:
        rows = [[html.escape(str(r.get("latest"))), html.escape(str(r.get("earlier"))), html.escape(str(r.get("opponent"))),
                 num(r.get("earlier_score")), num(r.get("latest_score")), num(r.get("drop")), whole(r.get("games"))]
                for r in sorted(s["forgetting"], key=lambda r: -(r.get("drop") or 0))[:20]]  # fmt: skip
        out.append("<h3>Forgetting in the last league fit (largest drops; unpaired, compare with the Elo intervals)</h3>" + table(
            ["Newest", "Earlier", "Opponent", "Earlier score", "Newest score", "Drop", "Games"], rows, (0, 1, 2)))  # fmt: skip
    if s["other_epoch_events"]:
        out.append(f'<p class="muted">{s["other_epoch_events"]} event(s) from earlier epochs are kept in history.jsonl and not shown.</p>')
    out.append("</section>")
    return "".join(out)


def render_html(summaries: list[dict[str, Any]]) -> str:
    stamp = time.strftime("%Y-%m-%d %H:%M")
    nav = ""
    if len(summaries) > 1:
        nav = "<nav>" + "".join(
            f'<a href="#{html.escape(s["league_id"], quote=True)}">{html.escape(s["game"] or s["league_id"])}</a>'
            for s in summaries
        ) + "</nav>"  # fmt: skip
    body = "".join(render_league(s) for s in summaries)
    return (
        '<!DOCTYPE html><html lang="en"><head><meta charset="utf-8">'
        '<meta name="viewport" content="width=device-width,initial-scale=1"><title>League history</title>'
        f"<style>{STYLE}</style></head><body><main><h1>League history</h1>"
        f'<p class="muted">Benchmark league and training quality, generated {stamp}. '
        "Circled points mark the champion; dashed lines are frozen roster players.</p>"
        f'{nav}{body}</main><div id="tip"></div><script>{SCRIPT}</script></body></html>'
    )


def render_markdown(summary: dict[str, Any]) -> str:
    s = summary
    lines = [f"# League history: {s['league_id']} ({s['game'] or 'unknown game'})", ""]
    lines.append(f"Champion: {s['champion'] or 'none'}. Epoch {s['epoch']}. Intervals are 95%.")
    lines += ["", "| Rank | Player | Update | Env steps | Elo | Score | ms / decision | Flags |", "|---:|---|---:|---:|---|---|---:|---|"]
    primary = s["primary_opponent"]
    for p in sorted(s["players"], key=lambda p: (p["rank"] is None, p["rank"] or 0)):
        cost = p.get("cost") or {}
        data = p["evals"].get(primary, {})
        flags = ", ".join(f for f in ("champion" if p["champion"] else "", p["regression"] if p["regression"] not in (None, "ok", "unknown") else "") if f)
        lines.append(
            f"| {whole(p['rank'])} | {p['id']} | {whole(cost.get('update'))} | {whole(cost.get('env_steps'))} | "
            f"{num(p['elo'], 0)} {interval(p['elo_ci95'], 0)} | {num(data.get('score'))} {interval(data.get('score_ci95'))} | "
            f"{num(p['latency_ms'])} | {flags} |"
        )
    if s["promotions"]:
        lines += ["", "## Promotions", ""]
        for event in s["promotions"]:
            paired = event.get("paired") or {}
            detail = f": difference {num(paired.get('diff'))} {interval(paired.get('ci95'))} over {paired.get('n')} pairs" if paired else ""
            lines.append(f"- {event['candidate']} vs {event.get('champion_before') or 'none'}: {event['decision']}{detail}")
    return "\n".join(lines) + "\n"


def build(manifest: Manifest, store: Store, pending: int | None = None) -> dict[str, Any]:
    """Write summary.json, summary.md and dashboard.html into the store."""
    summary = summarize(manifest, store, pending)
    store.write_derived("summary.json", json.dumps(summary, indent=1, sort_keys=True))
    store.write_derived("summary.md", render_markdown(summary))
    store.write_derived("dashboard.html", render_html([summary]))
    return summary
