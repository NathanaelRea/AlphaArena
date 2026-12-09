"""`alphaarena league`: ratings for checkpoints, the reference bot and random play (PRD S4).

    uv run alphaarena league CONFIG --players P1 P2 ... [--games N] [--per-run K] [--anchor NAME] [--out DIR]

A player is `reference`, `random`, a checkpoint file, or a run directory, which adds the run's checkpoints
(`checkpoints/vNNNNNN.pt`: all of them, or `--per-run K` evenly spaced with the last one included), so a
league over a run shows its progress even when win rates against a fixed set have saturated. Checkpoints
play greedily with their EMA weights by default (`[eval]`).

Multiplayer games. Every table of P players (P = the seat count of `[settings.eval]`, which must be fixed;
`--settings players=3`) is played: every combination of P different players, or when there are fewer
players than seats, every mix of them with at least two different ones. Each table plays the first
ceil(N / P) held-out seeds once in each of the P seat rotations (rotation r puts the table's i-th player in
seat (i + r) mod P), so every player sits in every seat on the same seeds: `--games N` (`[league] games`) is
games per table, rounded up to whole rotations. Single-player games: every player plays the first N held-out
seeds, and the players on one seed are compared as if at one table (a ranking by score on common seeds).

Ratings: Elo fitted by maximum likelihood (the Bradley-Terry model) over all pairwise outcomes. Every game
gives one outcome for each pair of seats held by different players: a win for the one with the higher score
(1 for a win, 0 for a loss, a share for a tie), a draw when the scores are equal (two losers of a three-seat
game draw). The model: P(i beats j) = 1 / (1 + 10^((R_j - R_i) / 400)), a draw counting half a win to each;
the ratings maximise the likelihood of every outcome at once (Newton's method), with one virtual draw
between every two players that met, so a player who won or lost every game still gets a finite rating. The
anchor (`--anchor`, `[league] anchor`: `auto` is the reference bot, else random play, else the mean) is
rated 0. Uncertainty: the fit is repeated on `[league] bootstrap` resamples of the games (tables or seeds,
with replacement), which accounts for outcomes of one game being correlated; reported as the standard
error and the 2.5 to 97.5 percentile interval, relative to the anchor.

Why not TrueSkill or online Elo: those update ratings one game at a time, so the result depends on the order
the games are fed in, and they exist for matchmaking while games keep coming. A league is a fixed batch of
games, for which the joint maximum-likelihood fit is order-free, uses every outcome, and with the bootstrap
gives honest intervals.

Output directory (default `runs/league-<time>`): `ratings.csv` (rank, player, Elo, standard error, interval,
games, mean score, fair share, pairwise wins / draws / losses), `pairwise.csv` (each pair: games, score of the
first against the second, the score the ratings predict), `games.csv` (one row per game: table, rotation,
seed, settings, the player in each seat and every seat's score), `league.json` (all of it).
"""
from __future__ import annotations

import argparse
import csv
import itertools
import json
import math
import os
import re
import sys
import time
from pathlib import Path
from typing import Any, Callable, Mapping, Sequence

import numpy as np

from ..config import Config
from .play import Player, RandomPlayer, ReferencePlayer, load_model_player, play, settings_for

ELO = 400.0 / math.log(10.0)          # Elo points per unit of log-odds
PRIOR_DRAWS = 1.0                     # virtual draws between every two players that met


# ---- players ------------------------------------------------------------------------------------

def _thin(items: list, k: int) -> list:
    """k items evenly spaced, the last one included (all when k <= 0 or k >= len)."""
    if k <= 0 or k >= len(items):
        return list(items)
    idx = sorted({round(i * (len(items) - 1) / (k - 1)) for i in range(k)} if k > 1 else {len(items) - 1})
    return [items[i] for i in idx]


def _version(p: Path) -> int | None:
    m = re.fullmatch(r"v(\d+)", p.stem)
    return int(m.group(1)) if m else None


def expand_players(specs: Sequence[str], per_run: int = 0) -> list[tuple[str, str]]:
    """(label, spec) for every player: `reference`, `random`, a checkpoint file, or a run directory's
    checkpoints (labels `<run>/v<version>`). Duplicates are dropped."""
    out: list[tuple[str, str]] = []
    for s in specs:
        if s in ("reference", "random"):
            out.append((s, s))
            continue
        p = Path(s)
        if p.is_dir():
            ck = sorted((x for x in (p / "checkpoints").glob("v*.pt") if _version(x) is not None), key=_version)
            if not ck:
                raise ValueError(f"{s}: no checkpoints/vNNNNNN.pt in this run directory")
            out += [(f"{p.resolve().name}/v{_version(x)}", str(x)) for x in _thin(ck, per_run)]
        elif p.is_file():                  # runs/x/checkpoints/v000010.pt -> x/v10, runs/x/best/best.pt -> x/best
            v, rp = _version(p), p.resolve()
            run = rp.parent.parent.name if rp.parent.name in ("checkpoints", "best") else rp.parent.name
            out.append((f"{run}/v{v}" if v is not None else f"{run}/{p.stem}", str(p)))
        else:
            raise ValueError(f"player {s!r}: not reference, random, a checkpoint or a run directory")
    seen, uniq = set(), []
    for label, spec in out:
        key = spec if spec in ("reference", "random") else str(Path(spec).resolve())
        if key in seen:
            continue
        seen.add(key)
        while label in {x for x, _ in uniq}:
            label += "'"
        uniq.append((label, spec))
    return uniq


class TablePlayer(Player):
    """Several players at one table: the one seated in the acting seat chooses (`seat_players[s]` plays seat s;
    one player may hold several seats). Pass it to `play()` as both player and opponent."""
    name = "table"

    def __init__(self, seat_players: Sequence[Player]):
        self.seat_players = list(seat_players)
        self.distinct = list({id(p): p for p in self.seat_players}.values())
        self.seats_of = {id(p): np.array([s for s, q in enumerate(self.seat_players) if q is p]) for p in self.distinct}

    def bind(self, sim, cfg):
        super().bind(sim, cfg)
        for p in self.distinct:
            p.bind(sim, cfg)

    def start(self, env_ids, seeds):
        for p in self.distinct:
            p.start(env_ids, seeds)

    def act(self, env_ids, bufs, rows):
        seat = bufs["to_play"][rows]
        out = np.zeros(len(rows), np.int32)
        for p in self.distinct:
            m = np.isin(seat, self.seats_of[id(p)])
            if m.any():
                out[m] = np.asarray(p.act(env_ids[m], bufs, rows[m]), np.int32)
        return out


def tables_for(m: int, seats: int) -> list[tuple[int, ...]]:
    """Every table of `seats` players out of m: all different when m >= seats, else every mix with at least
    two different players."""
    if m < 2:
        raise ValueError("a league needs at least two players")
    if m >= seats:
        return list(itertools.combinations(range(m), seats))
    return [t for t in itertools.combinations_with_replacement(range(m), seats) if len(set(t)) > 1]


# ---- ratings ------------------------------------------------------------------------------------

def pairwise_outcomes(groups: Sequence[Sequence[tuple[int, float]]]) -> tuple[np.ndarray, np.ndarray, np.ndarray, np.ndarray]:
    """Outcomes for every pair of different players in every group (a game, or the players on one seed):
    arrays i, j, s (i's points against j: 1, 0.5 or 0) and the group index."""
    I, J, S, G = [], [], [], []
    for g, grp in enumerate(groups):
        for (a, sa), (b, sb) in itertools.combinations(grp, 2):
            if a == b:
                continue
            I.append(a)
            J.append(b)
            S.append(1.0 if sa > sb else 0.0 if sa < sb else 0.5)
            G.append(g)
    return np.array(I, np.int64), np.array(J, np.int64), np.array(S, np.float64), np.array(G, np.int64)


def _tables(m: int, i, j, s, w) -> tuple[np.ndarray, np.ndarray]:
    W = np.zeros((m, m))
    N = np.zeros((m, m))
    np.add.at(W, (i, j), w * s)
    np.add.at(W, (j, i), w * (1 - s))
    np.add.at(N, (i, j), w)
    np.add.at(N, (j, i), w)
    return W, N


def fit_bt(W: np.ndarray, N: np.ndarray, iters: int = 200, tol: float = 1e-10) -> np.ndarray:
    """Maximum-likelihood Bradley-Terry strengths (log-odds units, mean 0 over players with games) for
    W[i, j] = points i scored against j, N[i, j] = N[j, i] = games between them. Newton's method with step
    halving; players without games get 0."""
    m = len(W)
    th = np.zeros(m)
    act = np.flatnonzero(N.sum(1) > 0)
    if len(act) < 2:
        return th
    free = act[1:]                                   # the first player with games stays at 0 while fitting

    def loglik(t):
        D = t[:, None] - t[None, :]
        return float(-(W * np.logaddexp(0.0, -D)).sum())
    L = loglik(th)
    for _ in range(iters):
        D = th[:, None] - th[None, :]
        P = 1.0 / (1.0 + np.exp(-D))
        g = (W - N * P).sum(1)
        Hm = N * P * (1 - P)
        A = np.diag(Hm.sum(1)) - Hm                 # minus the Hessian
        sub = A[np.ix_(free, free)] + 1e-9 * np.eye(len(free))
        step = np.zeros(m)
        step[free] = np.linalg.solve(sub, g[free])
        a = 1.0
        while True:
            t2 = th + a * step
            L2 = loglik(t2)
            if L2 >= L - 1e-12 or a < 1e-6:
                break
            a *= 0.5
        th, L = t2, L2
        if np.abs(a * step).max() < tol:
            break
    th[act] -= th[act].mean()
    return th


def ratings(m: int, i, j, s, g, n_groups: int, *, anchor: int | None, bootstrap: int = 200,
            prior: float = PRIOR_DRAWS, seed: int = 0) -> dict:
    """Elo ratings (anchor = 0, or mean 0 when None) with bootstrap standard errors and 95% intervals."""
    if prior > 0 and len(i):
        met = np.zeros((m, m), bool)
        met[i, j] = met[j, i] = True
        pi_, pj_ = np.nonzero(np.triu(met, 1))
    else:
        pi_ = pj_ = np.zeros(0, np.int64)

    def fit(w):
        W, N = _tables(m, i, j, s, w)
        if len(pi_):
            W[pi_, pj_] += prior / 2
            W[pj_, pi_] += prior / 2
            N[pi_, pj_] += prior
            N[pj_, pi_] += prior
        th = fit_bt(W, N)
        played = N.sum(1) > 0
        if anchor is not None and played[anchor]:
            th = th - th[anchor]
        elif played.any():
            th = th - th[played].mean()
        return th * ELO, played
    elo, played = fit(np.ones(len(i)))
    out = {"elo": elo, "played": played, "se": np.full(m, np.nan), "lo": np.full(m, np.nan), "hi": np.full(m, np.nan)}
    if bootstrap > 0 and n_groups > 1:
        rng = np.random.default_rng(seed)
        draws = np.empty((bootstrap, m))
        for b in range(bootstrap):
            cnt = np.bincount(rng.integers(0, n_groups, n_groups), minlength=n_groups).astype(np.float64)
            draws[b] = fit(cnt[g])[0]
        out["se"] = draws.std(axis=0, ddof=1)
        out["lo"], out["hi"] = np.percentile(draws, 2.5, axis=0), np.percentile(draws, 97.5, axis=0)
    return out


def expected_score(ri: float, rj: float) -> float:
    return 1.0 / (1.0 + 10 ** ((rj - ri) / 400.0))


# ---- playing the league -------------------------------------------------------------------------

def league(cfg: Config, specs: Sequence[str], *, games: int | None = None, per_run: int | None = None,
           anchor: str | None = None, settings: Mapping[str, Any] | None = None, out: str | os.PathLike | None = None,
           device: str | None = None, envs: int | None = None, bootstrap: int | None = None,
           log: Callable[[str], None] | None = None) -> dict:
    """Play the league (see the module docstring); write `out/` when given; return league.json's content."""
    from ..sim import load_schema, players_of, validate_settings
    from .play import heldout_seeds
    log = log or (lambda x: print(x, flush=True))
    lc = cfg.league
    games = int(games if games is not None else lc.games)
    if games < 1:
        raise ValueError("league: games must be at least 1")
    anchor = anchor if anchor is not None else lc.anchor
    bootstrap = int(bootstrap if bootstrap is not None else lc.bootstrap)
    schema = load_schema(cfg)
    entries = expand_players(specs, int(per_run if per_run is not None else lc.per_run))
    labels = [x for x, _ in entries]
    m = len(entries)
    if m < 2:
        raise ValueError("a league needs at least two players")
    if anchor == "auto":
        a_idx = labels.index("reference") if "reference" in labels else labels.index("random") if "random" in labels else None
    elif anchor in ("", "mean", None):
        a_idx = None
    elif anchor in labels:
        a_idx = labels.index(anchor)
    else:
        raise ValueError(f"anchor {anchor!r} is not one of the players {labels}")
    players: list[Player] = []
    info: list[dict] = []
    for label, spec in entries:
        if spec == "random":
            p: Player = RandomPlayer()
        elif spec == "reference":
            p = ReferencePlayer()
        else:
            p = load_model_player(cfg, spec, schema=schema, device=device)
        players.append(p)
        info.append({"label": label, "spec": spec, **p.describe()})
    spec_settings = cfg.settings.get("eval", {}) if settings is None else dict(settings)
    multi = schema.multiplayer
    t0 = time.time()
    rows: list[dict] = []
    groups: list[list[tuple[int, float]]] = []
    errors = 0
    P = 1
    tables: list[tuple[int, ...]] = [tuple(range(m))]
    if multi:
        probe = settings_for([0], spec_settings)[0]
        P = players_of(schema, validate_settings(schema, probe))
        n_seeds = -(-games // P)
        seeds = heldout_seeds(cfg, n_seeds)
        sets = settings_for(seeds, spec_settings)
        counts = {players_of(schema, validate_settings(schema, x)) for x in sets}
        if len(counts) > 1:
            raise ValueError(f"the league needs one seat count, but [settings.eval] gives {sorted(counts)}: "
                             "pass --settings players=N")
        tables = tables_for(m, P)
        log(f"league on {schema.game}: {m} players, {len(tables)} tables of {P}, {len(seeds)} seeds x {P} seat "
            f"rotations = {len(seeds) * P} games per table, {len(tables) * len(seeds) * P} games")
        for t, table in enumerate(tables):
            for r in range(P):
                seat_idx = [table[(s - r) % P] for s in range(P)]
                tp = TablePlayer([players[k] for k in seat_idx])
                res = play(cfg, tp, seeds, sets, opponent=tp, seats=0, envs=envs)
                for x in res:
                    row = {"table": t, "rotation": r, "seed": x.seed, "settings": x.settings,
                           "players": [labels[k] for k in seat_idx], "scores": x.scores, "steps": x.steps,
                           "error": x.error}
                    rows.append(row)
                    if x.result < 0:
                        errors += 1
                        continue
                    groups.append([(seat_idx[s], float(x.scores[s])) for s in range(P)])
            log(f"  table {t + 1}/{len(tables)} ({', '.join(labels[k] for k in table)}) done")
    else:
        seeds = heldout_seeds(cfg, games)
        sets = settings_for(seeds, spec_settings)
        log(f"league on {schema.game} (single-player: compared on common seeds): {m} players x {len(seeds)} seeds")
        per: list[list] = []
        for k, p in enumerate(players):
            per.append(play(cfg, p, seeds, sets, envs=envs))
            log(f"  {labels[k]}: {sum(x.win for x in per[-1])}/{len(seeds)} wins")
        for n, sd in enumerate(seeds):
            grp = []
            for k in range(m):
                x = per[k][n]
                rows.append({"table": 0, "rotation": 0, "seed": sd, "settings": x.settings, "players": [labels[k]],
                             "scores": [float(x.win)] if x.result >= 0 else [], "steps": x.steps, "error": x.error})
                if x.result < 0:
                    errors += 1
                grp.append((k, float(x.win) if x.result >= 0 else 0.0))
            groups.append(grp)
    i, j, s, g = pairwise_outcomes(groups)
    rt = ratings(m, i, j, s, g, len(groups), anchor=a_idx, bootstrap=bootstrap)
    res = _report(labels, info, rows, groups, (i, j, s), rt, P)
    res.update({"game": schema.game, "schema_hash": schema.hash, "config": cfg.path, "multiplayer": multi,
                "seats": P, "games_per_table": len(seeds) * P if multi else len(seeds), "seeds": [seeds[0], seeds[-1]],
                "settings": spec_settings, "tables": len(tables), "games": len(rows),
                "errors": errors, "anchor": labels[a_idx] if a_idx is not None else "mean", "bootstrap": bootstrap,
                "prior_draws": PRIOR_DRAWS, "method": "Elo by maximum likelihood (Bradley-Terry, draws as half wins) "
                "over all pairwise outcomes, bootstrap over games", "elapsed_s": round(time.time() - t0, 1)})
    if out is not None:
        _write(Path(out), res, rows, P, multi)
        res["out"] = str(out)
    _print(res, log)
    return res


def _report(labels, info, rows, groups, outcomes, rt, P) -> dict:
    m = len(labels)
    i, j, s = outcomes
    wins = np.zeros(m)
    draws = np.zeros(m)
    losses = np.zeros(m)
    for a, b, x in zip(i.tolist(), j.tolist(), s.tolist()):
        if x == 1.0:
            wins[a] += 1
            losses[b] += 1
        elif x == 0.0:
            wins[b] += 1
            losses[a] += 1
        else:
            draws[a] += 1
            draws[b] += 1
    n_games = np.zeros(m)
    score = np.zeros(m)
    for grp in groups:
        for k, sc in grp:
            n_games[k] += 1
            score[k] += sc
    table = []
    for k in range(m):
        played = bool(rt["played"][k])
        table.append({"player": labels[k], "elo": round(float(rt["elo"][k]), 1) if played else None,
                      "se": None if not played or math.isnan(rt["se"][k]) else round(float(rt["se"][k]), 1),
                      "ci95": [None, None] if not played or math.isnan(rt["lo"][k]) else
                      [round(float(rt["lo"][k]), 1), round(float(rt["hi"][k]), 1)],
                      "games": int(n_games[k]), "score": round(score[k] / n_games[k], 4) if n_games[k] else None,
                      "fair_share": round(1.0 / P, 4), "wins": int(wins[k]), "draws": int(draws[k]),
                      "losses": int(losses[k]), "version": info[k].get("version"), "spec": info[k]["spec"]})
    order = sorted(range(m), key=lambda k: (table[k]["elo"] is None, -(table[k]["elo"] or 0.0)))
    for r, k in enumerate(order):
        table[k]["rank"] = r + 1 if table[k]["elo"] is not None else None
    pts = np.zeros((m, m))
    cnt = np.zeros((m, m))
    np.add.at(pts, (i, j), s)
    np.add.at(pts, (j, i), 1 - s)
    np.add.at(cnt, (i, j), 1)
    np.add.at(cnt, (j, i), 1)
    pair = []
    for a, b in itertools.permutations(range(m), 2):
        if cnt[a, b]:
            ea, eb = table[a]["elo"], table[b]["elo"]
            pair.append({"a": labels[a], "b": labels[b], "games": int(cnt[a, b]), "score": round(pts[a, b] / cnt[a, b], 4),
                         "expected": round(expected_score(ea, eb), 4) if ea is not None and eb is not None else None})
    return {"players": info, "ratings": [table[k] for k in order], "pairwise": pair}


def _write(out: Path, res: dict, rows: list[dict], P: int, multi: bool) -> None:
    out.mkdir(parents=True, exist_ok=True)
    with open(out / "ratings.csv", "w", newline="") as f:
        w = csv.writer(f)
        w.writerow(["rank", "player", "elo", "se", "elo_lo", "elo_hi", "games", "score", "fair_share", "wins", "draws",
                    "losses", "version", "spec"])
        for r in res["ratings"]:
            w.writerow([r["rank"] or "", r["player"], _f(r["elo"]), _f(r["se"]), _f(r["ci95"][0]), _f(r["ci95"][1]),
                        r["games"], _f(r["score"]), r["fair_share"], r["wins"], r["draws"], r["losses"],
                        "" if r["version"] is None else r["version"], r["spec"]])
    with open(out / "pairwise.csv", "w", newline="") as f:
        w = csv.writer(f)
        w.writerow(["a", "b", "games", "score", "expected"])
        for p in res["pairwise"]:
            w.writerow([p["a"], p["b"], p["games"], p["score"], _f(p["expected"])])
    with open(out / "games.csv", "w", newline="") as f:
        w = csv.writer(f)
        n = P if multi else 1
        w.writerow(["table", "rotation", "seed", "settings", *[f"player_{k}" for k in range(n)],
                    *[f"score_{k}" for k in range(n)], "steps", "error"])
        for r in rows:
            sc = [f"{x:g}" for x in r["scores"]] + [""] * (n - len(r["scores"]))
            w.writerow([r["table"], r["rotation"], r["seed"], json.dumps(r["settings"], sort_keys=True, separators=(",", ":")),
                        *r["players"], *sc, r["steps"], r["error"] or ""])
    tmp = out / "league.json.tmp"
    tmp.write_text(json.dumps(res, indent=1, default=str))
    os.replace(tmp, out / "league.json")


def _f(x) -> str:
    return "" if x is None else f"{x:g}"


def _print(res: dict, log: Callable[[str], None]) -> None:
    rows = [["rank", "player", "elo", "95% interval", "games", "score", "W/D/L"]]
    for r in res["ratings"]:
        lo, hi = r["ci95"]
        rows.append([str(r["rank"] or "-"), r["player"], "-" if r["elo"] is None else f"{r['elo']:+.0f}",
                     "" if lo is None else f"[{lo:+.0f}, {hi:+.0f}]", str(r["games"]),
                     "-" if r["score"] is None else f"{r['score']:.3f}", f"{r['wins']}/{r['draws']}/{r['losses']}"])
    wid = [max(len(row[c]) for row in rows) for c in range(len(rows[0]))]
    log(f"ratings (Elo, {res['anchor']} = 0; fair share {1 / res['seats']:.3f}; {res['games']} games, "
        f"{res['errors']} errors):")
    for row in rows:
        log("  " + "  ".join(c.ljust(w) if k == 1 else c.rjust(w) for k, (c, w) in enumerate(zip(row, wid))))


def main(argv: list[str] | None = None) -> int:
    from ..cli import add_config_args, load_config_args
    from .play import _parse_settings
    ap = argparse.ArgumentParser(prog="alphaarena league",
                                 description="Round-robin tables of checkpoints and baselines, with Elo ratings.")
    add_config_args(ap)
    ap.add_argument("--players", nargs="+", required=True, metavar="PLAYER",
                    help="`reference`, `random`, checkpoint files, or run directories (all their checkpoints)")
    ap.add_argument("--games", type=int, help="games per table (multiplayer, rounded up to whole seat rotations) "
                                              "or seeds (single-player); default [league] games")
    ap.add_argument("--per-run", type=int, help="checkpoints taken from each run directory, evenly spaced "
                                                "(default [league] per_run; 0 = all)")
    ap.add_argument("--anchor", help="the player rated 0 (default [league] anchor: auto = reference, else random)")
    ap.add_argument("--bootstrap", type=int, help="resamples for the intervals (default [league] bootstrap)")
    ap.add_argument("--settings", action="append", default=[], metavar="KEY=VALUE",
                    help="override [settings.eval] (repeatable), e.g. players=4")
    ap.add_argument("--out", help="output directory (default runs/league-<time>)")
    ap.add_argument("--device", help="device for checkpoints (default eval.device)")
    ap.add_argument("--envs", type=int, help="games played together (default eval.envs)")
    args = ap.parse_args(argv)
    cfg = load_config_args(args)
    out = args.out or str(Path("runs") / f"league-{time.strftime('%Y%m%d-%H%M%S')}")
    try:
        extra = _parse_settings(args.settings)
        settings = {**cfg.settings.get("eval", {}), **extra} if extra else None
        league(cfg, args.players, games=args.games, per_run=args.per_run, anchor=args.anchor, settings=settings,
               out=out, device=args.device, envs=args.envs, bootstrap=args.bootstrap)
    except (OSError, ValueError) as e:
        print(f"alphaarena league: {e}", file=sys.stderr)
        return 1
    print(f"-> {out}")
    return 0
