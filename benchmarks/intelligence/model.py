"""Small shared entity/action network with optional per-seat memory.

The input vocabulary is fixed before any adapter is opened. Gradients flow
through the entire unrolled sequence, including the memory transition.
"""

from collections import deque
from dataclasses import dataclass
from functools import lru_cache
from hashlib import blake2b

import numpy as np

WIDTH = 128
HIDDEN = 24
BIDS = 5
MODES = ("none", "bounded", "recurrent", "summary", "embedding", "belief", "prediction")


@lru_cache(None)
def bucket(name):
    return (
        int.from_bytes(blake2b(name.encode(), digest_size=4).digest(), "little") % WIDTH
    )


@dataclass
class Observation:
    key: str
    entities: np.ndarray
    actions: np.ndarray
    revealed: int = -1


def encode(frame, schema, layout):
    """Name, position and type features using only visible fields and legal actions."""
    entities = []
    revealed = -1
    for i, ids in enumerate(frame.entity_ids):
        spec = schema["entity_types"][i]
        fields = spec.get("fields", [])
        for j, token in enumerate(ids):
            x = np.zeros(WIDTH, np.float32)
            x[bucket(f"{spec['name']}.{token}")] = 1
            x[bucket(f"row:{i}:{j}")] += 1
            for k in layout["entity_public_indices"][i]:
                name = fields[k]["name"]
                value = frame.entity_fields[i][len(fields) * j + k]
                x[bucket("field:" + name)] += np.arcsinh(value)
                x[bucket(f"column:{i}:{k}")] += np.tanh(value)
                if name == "rival_bid" and schema["game"] == "auction":
                    revealed = int(value)
            entities.append(x)
    actions = []
    for j, t in enumerate(frame.action_types):
        x = np.zeros(WIDTH, np.float32)
        spec = schema["action_types"][t]
        x[bucket("move:" + spec["name"])] = 1
        x[bucket(f"type:{t}")] += 1
        x[bucket(f"id:{frame.action_ids[j]}")] += 1
        for k in layout["action_public_indices"]:
            x[bucket("field:" + layout["action_field_names"][k])] += np.arcsinh(
                frame.action_fields[j * layout["n_action_fields"] + k]
            )
        for k, slot in enumerate(spec.get("slots", [])):
            index = frame.action_slots[j * layout["max_slots"] + k]
            if index >= 0:
                et = layout["entity_names"].index(slot["target"])
                x += entities[sum(frame.entity_counts[:et]) + index]
        actions.append(x)
    return Observation(
        frame.public_obs_hash,
        np.stack(entities) if entities else np.zeros((1, WIDTH), np.float32),
        np.stack(actions),
        revealed,
    )


def softmax(x):
    v = np.exp(x - x.max())
    return v / v.sum()


class Memory:
    def __init__(self):
        self.hidden = np.zeros(HIDDEN, np.float32)
        self.counts = np.ones(BIDS, np.float32)
        self.recent = deque(maxlen=4)
        self.steps = 0

    def begin(self, obs, mode):
        x = np.zeros(WIDTH, np.float32)
        if obs.revealed >= 0:
            self.counts[obs.revealed] += 1
        if mode == "belief":
            # Posterior predictive frequencies for the categorical bid model.
            x[:BIDS] = self.counts / self.counts.sum()
        if mode == "embedding" and self.counts.sum() > BIDS:
            x[int(self.counts.argmax())] = 1
        if mode == "bounded":
            for j, row in enumerate(self.recent):
                x += np.roll(row, j * 11) / (1 + j)
        self.recent.appendleft(obs.entities.mean(0))
        self.steps += 1
        return x


class Policy:
    def __init__(self, mode, seed=0):
        if mode not in MODES:
            raise ValueError(mode)
        self.mode = mode
        random = np.random.default_rng(seed)
        self.w = {
            k: random.normal(0, 0.12, size=shape).astype(np.float32)
            for k, shape in {
                "entity": (WIDTH, HIDDEN),
                "action": (WIDTH, HIDDEN),
                "context": (WIDTH, HIDDEN),
                "memory": (HIDDEN, HIDDEN),
                "next": (HIDDEN, BIDS),
            }.items()
        }
        self.version = 0
        self.cache = {}

    def save(self, path):
        np.savez(path, **self.w, mode=self.mode, version=self.version)

    @classmethod
    def load(cls, path):
        with np.load(path, allow_pickle=False) as data:
            model = cls(str(data["mode"]))
            model.w = {k: data[k] for k in model.w}
            model.version = int(data["version"])
        return model

    def forward(self, o, mem):
        w = self.w
        context = mem.begin(o, self.mode)
        previous = mem.hidden
        e = np.tanh(o.entities @ w["entity"])
        a = np.tanh(o.actions @ w["action"])
        u = e.mean(0) + context @ w["context"]
        if self.mode in ("recurrent", "prediction"):
            u += previous @ w["memory"]
        h = np.tanh(u)
        if self.mode == "summary":
            h = previous * 0.7 + h * 0.3
        mem.hidden = h
        return (
            softmax(a @ h),
            softmax(h @ w["next"]),
            (o, context, e, a, previous, h, u),
        )

    def gradients(self, episode):
        """Backpropagate imitation and optional next-revealed-bid losses."""
        w = self.w
        g = {k: np.zeros_like(v) for k, v in w.items()}
        mem = Memory()
        tape = []
        for i, (obs, label) in enumerate(episode):
            logits, bids, inputs = self.forward(obs, mem)
            logits[label] -= 1
            future = episode[i + 1][0].revealed if i + 1 < len(episode) else -1
            if self.mode == "prediction" and future >= 0:
                bids[future] -= 1
            else:
                bids.fill(0)
            tape.append((logits, bids, inputs))
        dh = np.zeros(HIDDEN, np.float32)
        for error, bids, (obs, x, e, a, prev, h, u) in reversed(tape):
            dh += a.T @ error + w["next"] @ bids
            g["next"] += np.outer(h, bids)
            g["action"] += obs.actions.T @ (np.outer(error, h) * (1 - a * a))
            blend = 0.3 if self.mode == "summary" else 1.0
            du = dh * blend * (1 - np.tanh(u) ** 2)
            g["entity"] += obs.entities.T @ ((1 - e * e) * du / len(e))
            g["context"] += np.outer(x, du)
            if self.mode in ("recurrent", "prediction"):
                g["memory"] += np.outer(prev, du)
                dh = w["memory"] @ du
            else:
                dh = dh * (1 - blend)
        return g

    def fit(self, episodes, epochs, seed):
        # Independent optimizer state for every adaptation arm.
        rng = np.random.default_rng(seed)
        m = {k: np.zeros_like(v) for k, v in self.w.items()}
        v = {k: np.zeros_like(a) for k, a in self.w.items()}
        steps = 0
        for _ in range(epochs):
            for i in rng.permutation(len(episodes)):
                episode = episodes[i]
                if not episode:
                    continue
                g = self.gradients(episode)
                steps += 1
                for k, grad in g.items():
                    grad /= len(episode)
                    m[k] = m[k] * 0.9 + 0.1 * grad
                    v[k] = v[k] * 0.999 + 0.001 * grad**2
                    self.w[k] -= (
                        0.004
                        * (m[k] / (1 - 0.9**steps))
                        / (np.sqrt(v[k] / (1 - 0.999**steps)) + 1.0e-7)
                    )
        self.version += steps
        self.cache.clear()
        return steps

    def cached(self, obs, mem, settings):
        # Store the entire transition so a cache hit advances memory exactly once.
        key = (
            self.version,
            self.mode,
            obs.key,
            settings,
            mem.hidden.tobytes(),
            mem.counts.tobytes(),
            tuple(x.tobytes() for x in mem.recent),
        )
        if key not in self.cache:
            p, b, _ = self.forward(obs, mem)
            if len(self.cache) >= 2048:
                self.cache.clear()
            self.cache[key] = (p, b, mem.hidden.copy())
        else:
            mem.begin(obs, self.mode)
            mem.hidden = self.cache[key][2].copy()
        return self.cache[key][:2]


def batch(requests, *, mixed=False, padded=False):
    """Group concurrent jobs by shared policy. Flat packing avoids padding to maxima."""
    groups = {}
    results = [None] * len(requests)
    for i, (policy, obs) in enumerate(requests):
        groups.setdefault(policy, []).append((i, obs))
    for model, items in groups.items():
        if model.mode != "none":
            raise ValueError("stateless batching requires a memory-free network")

        def project(field, weight, items=items, model=model):
            inputs = [getattr(obs, field) for _, obs in items]
            lengths = [len(x) for x in inputs]
            x = (
                np.concatenate(inputs)
                if not padded
                else np.stack(
                    [np.pad(a, ((0, max(lengths) - len(a)), (0, 0))) for a in inputs]
                )
            )
            matrix = model.w[weight]
            if mixed:
                x = x.astype(np.float16)
                matrix = matrix.astype(np.float16)
            y = np.tanh((x @ matrix).astype(np.float32))
            if padded:
                return [row[:n] for row, n in zip(y, lengths, strict=True)]
            return np.split(y, np.cumsum(lengths)[:-1])

        entities = project("entities", "entity")
        actions = project("actions", "action")
        for (index, _), e, a in zip(items, entities, actions, strict=True):
            results[index] = softmax(a @ np.tanh(e.mean(0)))
    return results
