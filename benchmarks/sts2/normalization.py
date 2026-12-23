"""State comparison helpers from AlphaDefect's combat_diff.py and run_diff.py.

MIT, copyright (c) 2026 Qiyue Chen. See games/sts2/UPSTREAM.md.
"""

import json
import re

_SUFFIX = re.compile(r"(MOVE|POWER|ORB|CARD|STATUS)$")


# Rust 内核里同一内容的别名（事件专用的变体等）→ 游戏的名字
_ALIAS = {"DENSEVEGETATIONWRIGGLER": "WRIGGLER"}


def norm(name) -> str | None:
    if name is None:
        return None
    s = re.sub(r"[^A-Z0-9]", "", str(name).upper())
    while (
        t := _SUFFIX.sub("", s)
    ) != s and t:  # 后缀可能叠着（如能力 FREE_POWER 的 ID 再带 POWER）
        s = t
    return _ALIAS.get(s, s)


def powers(ps) -> list:
    return sorted([norm(n), a] for n, a in ps)


def alive_ordinal(enemies: list, idx):
    """目标敌人 → 它在“活着的敌人”里的序号（两边敌人列表是否保留死者不同，用序号对齐）。"""
    if idx is None:
        return None
    alive = [i for i, e in enumerate(enemies) if e["alive"]]
    return alive.index(idx) if idx in alive else f"dead{idx}"


def rp(c: dict) -> list:
    """牌的重放次数（Hidden Gem 等）：非 0 时作为牌的最后一项 "r<次数>"。"""
    return [f"r{c['replay']}"] if c.get("replay") else []


def canon_cs(s: dict) -> dict:
    if not s.get("in_combat"):
        return {"over": True, "won": bool(s.get("won"))}
    p = s["player"]
    enemies = s["enemies"]
    out = {
        "over": False,
        "round": s.get("round"),  # 轮数（C# RoundNumber）
        "player_turn": s.get(
            "player_turn"
        ),  # 玩家回合号（C# PlayerCombatState.TurnNumber，含 Ambergris 等额外回合）
        "player": {
            "hp": p["hp"],
            "max_hp": p["max_hp"],
            "block": p["block"],
            "energy": p["energy"],
            "powers": powers(p["powers"]),
            "orb_slots": p["orb_slots"],
            "orbs": [[norm(o[0]), o[1], o[2]] for o in p["orbs"]],
        },
        "hand": [[norm(c["id"]), c["up"], c.get("cost")] + rp(c) for c in s["hand"]],
        "draw": [[norm(c["id"]), c["up"]] + rp(c) for c in s["draw"]],
        "discard": [[norm(c["id"]), c["up"]] + rp(c) for c in s["discard"]],
        "exhaust": [[norm(c["id"]), c["up"]] + rp(c) for c in s["exhaust"]],
        "enemies": [],
    }
    for e in enemies:
        if not e["alive"]:
            continue
        its = e.get("intents", [])
        out["enemies"].append(
            {
                "id": norm(e["id"]),
                "hp": e["hp"],
                "max_hp": e["max_hp"],
                "block": e["block"],
                "powers": powers(e["powers"]),
                "attacks": sorted(
                    [d, h] for t, d, h in its if t in ("Attack", "DeathBlow")
                ),
                "~move": e.get("move"),
                "~intents": sorted({t for t, _, _ in its}),
            }
        )
    ch = []
    pots = p["potions"]
    for c in s.get("choices", []):
        if c[0] == "play":
            c = [c[0], c[1], alive_ordinal(enemies, c[2])]
        elif c[0] == "potion":  # 栏位号两边口径不同（C# 有空栏），按药水名对应
            c = ["potion", norm(pots[c[1]]), alive_ordinal(enemies, c[2])]
        elif c[0] == "select":
            c = ["select", norm(c[1]), c[2], c[3]]
        ch.append(c)
    out["choices"] = ch
    return out


def canon_rs(r: dict) -> dict:
    s = r["state"]
    if s["phase"] in ("Victory", "Defeat"):
        return {"over": True, "won": s["phase"] == "Victory"}
    p = s["player"]
    deck = s["deck"]
    enemies = s["encounter"]
    for e in enemies:
        e["alive"] = not e["is_dead"] and not e.get("is_escaped") and e["hp"] > 0

    def card(c, hand=False):
        v = [norm(c["id"]), 1 if c.get("upgraded") else 0]
        if hand:  # 不能打出的牌（诅咒等）与 X 费牌，C# 记 −1
            v.append(
                -1
                if c.get("base_cost", 0) < 0 or c.get("x_cost")
                else c.get("cost_override", c.get("base_cost"))
            )
        return v + rp(c)

    out = {
        "over": False,
        "round": s.get("round"),
        "player_turn": s.get("player_turn"),
        "player": {
            "hp": p["hp"],
            "max_hp": p["max_hp"],
            "block": p["block"],
            "energy": p["energy"],
            "powers": powers([[q["name"], q["amount"]] for q in p["powers"]]),
            "orb_slots": p.get("orb_slots", 0),
            "orbs": [
                [norm(o["type"]), o["passive"], o["evoke"]] for o in p.get("orbs", [])
            ],
        },
        "hand": [card(c, True) for c in deck["hand"]],
        "draw": [card(c) for c in deck["draw_pile"]],
        "discard": [card(c) for c in deck["discard_pile"]],
        "exhaust": [card(c) for c in deck["exhaust_pile"]],
        "enemies": [],
    }
    for e in enemies:
        if not e["alive"]:
            continue
        its = e.get("intents", [])
        out["enemies"].append(
            {
                "id": norm(e["kind"]),
                "hp": e["hp"],
                "max_hp": e["max_hp"],
                "block": e["block"],
                "powers": powers([[q["name"], q["amount"]] for q in e["powers"]]),
                "attacks": sorted(
                    [it.get("effective_amount", it.get("amount")), it.get("times", 1)]
                    for it in its
                    if it["kind"] in ("Attack", "DeathBlow")
                ),
                "~move": e.get("move_state"),
                "~intents": sorted({it["kind"] for it in its}),
            }
        )
    opts = (r.get("choice") or {}).get("cards", [])
    ch = []
    for a in r["actions"]:
        k = a[0]
        if k == "play":
            ch.append(["play", a[1], alive_ordinal(enemies, a[2])])
        elif k == "potion":
            ch.append(
                ["potion", norm(p["potions"][a[1]]), alive_ordinal(enemies, a[2])]
            )
        elif k == "select":  # 选项下标 → (牌名, 升级, 同名同升级的选项里排第几)
            o = opts[a[1]]
            key = (o["id"], bool(o.get("upgraded")))
            nth = sum(
                1 for x in opts[: a[1]] if (x["id"], bool(x.get("upgraded"))) == key
            )
            ch.append(["select", norm(o["id"]), 1 if o.get("upgraded") else 0, nth])
        else:
            ch.append(list(a))
    out["choices"] = ch
    return out


def first_diff(a, b, path=""):
    """两个规范化状态的第一个不同之处：(路径, C# 值, Rust 值)；候选按集合比较。"""
    if isinstance(a, dict) and isinstance(b, dict):
        for k in a.keys() | b.keys():
            pass
        order = [
            k
            for k in (
                "over",
                "won",
                "round",
                "player_turn",
                "player",
                "enemies",
                "hand",
                "draw",
                "discard",
                "exhaust",
                "choices",
            )
            if k in a or k in b
        ]
        order += sorted(
            k for k in (a.keys() | b.keys()) - set(order) if not k.startswith("~")
        )
        for k in order:
            if k == "choices":
                sa = sorted(map(json.dumps, a.get(k, [])))
                sb = sorted(map(json.dumps, b.get(k, [])))
                if sa != sb:
                    return (
                        path + k,
                        sorted(set(sa) - set(sb)),
                        sorted(set(sb) - set(sa)),
                    )
                continue
            d = first_diff(a.get(k), b.get(k), f"{path}{k}.")
            if d:
                return d
        return None
    if (
        isinstance(a, list)
        and isinstance(b, list)
        and path.rstrip(".").split(".")[-1] in ("enemies",)
    ):
        if len(a) != len(b):
            return (
                path.rstrip(".") + ".count",
                [e.get("id") for e in a],
                [e.get("id") for e in b],
            )
        for i, (x, y) in enumerate(zip(a, b)):
            d = first_diff(x, y, f"{path}{i}.")
            if d:
                return d
        return None
    return None if a == b else (path.rstrip("."), a, b)


def canon_run_cs(s: dict) -> dict:
    r = s["run"]
    return {
        "act": r["act"],
        "hp": r["hp"],
        "max_hp": r["max_hp"],
        "gold": r["gold"],
        "deck": [[norm(c["id"]), c["up"]] for c in r["deck"]],
        "relics": [norm(x) for x in r["relics"]],
        "potions": [norm(x) for x in r["potions"] if x],
        "choices": [canon_choice(c) for c in s.get("choices", [])],
    }


def canon_run_rs(st: dict, actions: list) -> dict:
    r = st["run"]
    return {
        "act": r["act"],
        "hp": r["hp"],
        "max_hp": r["max_hp"],
        "gold": r["gold"],
        "deck": [[norm(c["id"]), c["up"]] for c in r["deck"]],
        "relics": [norm(x) for x in r["relics"]],
        "potions": [norm(x) for x in r["potions"] if x],
        "choices": [canon_choice(c) for c in actions],
    }


def canon_choice(c: list) -> list:
    if (
        c
        and c[0] in ("potion", "discard_potion", "relic", "card_reward", "select")
        and len(c) > 1
        and isinstance(c[1], str)
    ):
        return [c[0], norm(c[1])] + list(c[2:])
    if c and c[0] in ("reward", "buy") and len(c) > 2:
        x = c[2]
        x = (
            norm(x)
            if isinstance(x, str)
            else [norm(y) + ("+" if y.endswith("+") else "") for y in x]
            if isinstance(x, list)
            else x
        )
        return [c[0], c[1], x] + list(c[3:])
    return list(c)
