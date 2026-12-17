# Adapted from AlphaDefect (https://github.com/hmty-CHEN/AlphaDefect-Public, MIT, (c) 2026 Qiyue Chen), python/sts2rl/train.py at 51b6ccb.
"""PPO learner (PRD T1), adapted from AlphaDefect's learner.

One update (`Learner.update`) on a batch of trajectories (whole, or segments of them):

0. What it trains on (`UpdateBuffer`): trajectories and segments (rollout.py) in the order they arrived,
   taken whole until `train.steps_per_update` fresh steps are in (and the other seats' last pieces of a
   game whose last piece crossed the target, so a game counts in one update); the rest waits for the next
   update. So an update trains on `steps_per_update` steps plus less than one piece per seat (at most
   `train.segment_steps` steps each), however many games end at once.
1. Staleness, per step (as AlphaDefect): a step is fresh when the policy version that chose it is at most
   `train.max_staleness` versions behind the learner (and not ahead of it). Only fresh steps enter the
   losses, policy and value alike; stale steps stay in their trajectory, so rewards and GAE are computed
   over the whole piece with the stored behaviour values. A piece with no fresh step is dropped from
   learning but still counted in the statistics (so they do not favour short games).
2. Rewards from the frames (`rollout.RewardFn`), GAE(lambda) with the behaviour values per trajectory piece
   (one seat's decisions in one game, S1, or a segment of them bootstrapped from the behaviour value at
   the seat's next decision), returns = advantages + values; advantages normalized over the fresh steps.
3. `train.epochs` passes over the fresh steps in minibatches of about `train.minibatch`: ratio of the
   current policy to the behaviour policy (the log-probability the actor sampled with), clipped surrogate,
   value MSE to the returns, entropy bonus, gradient norm clip. A minibatch whose gradient norm is not
   finite is skipped and counted (guarded step; parameters and Adam state unchanged). With
   `train.target_kl` an update stops early when an epoch's mean approx KL exceeds 1.5 x target_kl.
4. The version goes up by one and the EMA of the weights (`train.ema_decay`) is updated; `publish` writes
   weights and EMA for the actors and evaluators. The EMA warms up: its decay after version v is
   min(ema_decay, (1 + v) / (10 + v)) (`ema_decay_at`), so early in a run it follows the weights instead of
   averaging them with the random initialization (with 0.99 from the start, 40 updates would still give the
   initial weights two thirds of the average).
"""
from __future__ import annotations

import math
import os
import queue
import threading
import time
from collections import deque
from dataclasses import dataclass, field

import numpy as np
import torch
import torch.nn.functional as F

from ..config import Config, ConfigError
from ..model.batch import select, to_batch
from ..model.inputs import InputSpec
from ..model.net import PolicyValueNet, log_prob, log_softmax
from ..schema import Schema
from .actor import publish_weights
from .rollout import RewardFn, TrajBatch, concat_batches, explained_variance, gae

MB_WORKERS = 2                          # threads building minibatches


def fresh_mask(version_now: int, versions: np.ndarray, max_staleness: int) -> np.ndarray:
    """Steps chosen by a policy at most `max_staleness` versions older than `version_now` (and not newer)."""
    lag = int(version_now) - np.asarray(versions, np.int64)
    return (lag >= 0) & (lag <= int(max_staleness))


def learner_threads(configured: int, device: torch.device) -> int:
    """Torch intra-op threads for the learner process: `train.learner_threads` when set (> 0); otherwise half
    the CPUs, at most 8 (on the GPU they build minibatches next to the actor processes)."""
    if configured > 0:
        return int(configured)
    return max(1, min(8, (os.cpu_count() or 2) // 2))


def _same_game(b: TrajBatch, i: int, j: int) -> bool:
    rank = b.rank if b.rank is not None else np.zeros(b.n_traj, np.int32)
    return bool(b.game[i] == b.game[j] and rank[i] == rank[j])


class UpdateBuffer:
    """Trajectory pieces received but not trained on yet, in arrival order. `fresh(version)` counts their
    fresh steps; `take(version, target)` returns the oldest pieces, whole, up to the first point where
    `target` fresh steps are in (so at most one piece over, or the other seats' last pieces of that piece's
    game), and keeps the rest for the next update."""

    def __init__(self, max_staleness: int):
        self.max_staleness = int(max_staleness)
        self.parts: deque[TrajBatch] = deque()

    def add(self, batch: TrajBatch) -> None:
        if batch is not None and batch.n_traj:
            self.parts.append(batch)

    @property
    def n_steps(self) -> int:
        return sum(p.n_steps for p in self.parts)

    def _fresh_per_traj(self, b: TrajBatch, version: int) -> np.ndarray:
        f = fresh_mask(version, b.version, self.max_staleness)
        return np.bincount(np.repeat(np.arange(b.n_traj), b.ep_len), weights=f, minlength=b.n_traj).astype(np.int64)

    def fresh(self, version: int) -> int:
        return int(sum(int(fresh_mask(version, p.version, self.max_staleness).sum()) for p in self.parts))

    def take(self, version: int, target: int) -> TrajBatch | None:
        """None when the buffer is empty."""
        out: list[TrajBatch] = []
        got = 0
        while self.parts and got < target:
            p = self.parts.popleft()
            per = self._fresh_per_traj(p, version)
            if got + int(per.sum()) <= target:
                out.append(p)
                got += int(per.sum())
                continue
            k = int(np.searchsorted(np.cumsum(per), target - got)) + 1     # pieces up to the target, inclusive
            while k < p.n_traj and p.ended[k] and p.ended[k - 1] and _same_game(p, k - 1, k):
                k += 1                      # a game's last pieces (one per seat) stay together: it counts once
            out.append(p.subset(np.arange(k)))
            if k < p.n_traj:
                self.parts.appendleft(p.subset(np.arange(k, p.n_traj)))
            got = target
        return concat_batches(out) if out else None


def params_finite(net: torch.nn.Module) -> bool:
    return bool(torch.stack([p.detach().isfinite().all() for p in net.parameters()]).all())


def guarded_step(net: torch.nn.Module, opt: torch.optim.Optimizer, max_norm: float) -> tuple[torch.Tensor, torch.Tensor]:
    """Clip gradients and step, unless the gradient norm is not finite (then parameters and Adam state stay
    as they were). Fused Adam skips through `found_inf` without a host sync (as AlphaDefect); otherwise the
    check syncs. Returns (skipped 1.0/0.0, grad norm before clipping) as tensors on the device."""
    gn = torch.nn.utils.clip_grad_norm_(net.parameters(), max_norm if max_norm > 0 else float("inf"))
    bad = (~torch.isfinite(gn)).float()
    if opt.defaults.get("fused"):
        opt.found_inf = bad
        try:
            opt.step()
        finally:
            del opt.found_inf
    elif not bool(bad.item()):
        opt.step()
    return bad, gn.detach()


def restore_optimizer(opt: torch.optim.Optimizer, state: dict, lr: float) -> None:
    """Load a saved optimizer state but keep this run's learning rate and kernel choice (fused / foreach):
    a resumed run may change `train.lr` or move between CPU and GPU. Adam's step counters go where this
    optimizer's kernel wants them: on the parameter's device for fused (or capturable) Adam, on the CPU
    otherwise (`load_state_dict` places them by the saved run's kernel, so a state saved by a CPU learner
    would leave them on the CPU, which fused Adam on the GPU refuses)."""
    keep = {k: opt.defaults.get(k) for k in ("fused", "foreach")}
    opt.load_state_dict(state)
    for g in opt.param_groups:
        g["lr"] = lr
        g.update(keep)
        on_device = bool(g.get("fused") or g.get("capturable"))
        for p in g["params"]:
            st = opt.state.get(p, {}).get("step")
            if torch.is_tensor(st):
                opt.state[p]["step"] = st.to(device=p.device if on_device else "cpu", dtype=torch.float32)


def ema_decay_at(decay: float, version: int) -> float:
    """The EMA decay applied when the weights reach `version`: `decay`, warmed up over the first updates."""
    return min(float(decay), (1.0 + version) / (10.0 + version))


def make_optimizer(net: torch.nn.Module, lr: float, device: torch.device) -> torch.optim.Optimizer:
    if device.type == "cuda":
        try:
            return torch.optim.Adam(net.parameters(), lr=lr, eps=1e-5, fused=True)
        except (RuntimeError, TypeError):
            pass
    return torch.optim.Adam(net.parameters(), lr=lr, eps=1e-5)


@dataclass
class Prepared:
    """What one update trains on."""
    batch: TrajBatch
    fresh: np.ndarray                       # bool [N]
    rewards: np.ndarray                     # float32 [N]
    adv: np.ndarray                         # float32 [N] raw advantages
    ret: np.ndarray                         # float32 [N]
    use: np.ndarray                         # int64 indices of fresh steps
    adv_norm: np.ndarray                    # float32 [N] (normalized over `use`; 0 elsewhere)
    dropped_games: int = 0                  # trajectories with steps but without a fresh one
    stats: dict = field(default_factory=dict)


def prepare(batch: TrajBatch, version: int, cfg: Config, reward_fn: RewardFn) -> Prepared:
    tc = cfg.train
    fresh = fresh_mask(version, batch.version, tc.max_staleness)
    rewards = reward_fn.rewards(batch, tc.gamma)
    adv, ret = gae(batch.value, rewards, batch.ep_len, tc.gamma, tc.gae_lambda, boot=batch.boot)
    use = np.flatnonzero(fresh)
    adv_n = np.zeros_like(adv)
    if len(use):
        a = adv[use]
        adv_n[use] = (a - a.mean()) / (a.std() + 1e-8)
    traj = np.repeat(np.arange(batch.n_traj), batch.ep_len)
    fresh_per = np.bincount(traj, weights=fresh, minlength=batch.n_traj)
    dropped = int(((fresh_per == 0) & (batch.ep_len > 0)).sum())
    return Prepared(batch, fresh, rewards, adv, ret, use, adv_n, dropped_games=dropped)


class _Minibatches:
    """Minibatches for every epoch, built by background threads (select + to_batch + copy to the device)
    while earlier ones train; worker w builds minibatches w, w + W, ... and they are consumed in order.
    Iterating yields (epoch, batch, per-step tensors); `close()` stops the workers (early stop)."""

    def __init__(self, spec: InputSpec, p: Prepared, orders: list[np.ndarray], size: int, device: torch.device,
                 attention: str, workers: int = 2):
        self.items: list[tuple[int, np.ndarray]] = []
        for e, order in enumerate(orders):
            n_mb = max(1, int(round(len(order) / max(1, size))))
            self.items += [(e, idx) for idx in np.array_split(order, n_mb)]
        self.workers = max(1, min(workers, len(self.items)))
        self.qs = [queue.Queue(maxsize=2) for _ in range(self.workers)]
        self.stop = threading.Event()
        self.wait = 0.0
        b = p.batch
        per_step = {"a": b.action.astype(np.int64), "olp": b.logp, "adv": p.adv_norm, "ret": p.ret}

        def work(w: int):
            q = self.qs[w]
            try:
                for e, idx in self.items[w::self.workers]:
                    bt = to_batch(spec, select(b.frames, idx), device, attention=attention)
                    t = {k: torch.from_numpy(np.ascontiguousarray(v[idx])).to(device, non_blocking=True)
                         for k, v in per_step.items()}
                    while not self.stop.is_set():
                        try:
                            q.put((e, bt, t), timeout=0.5)
                            break
                        except queue.Full:
                            pass
                    if self.stop.is_set():
                        return
            except BaseException as ex:      # raised in the main thread
                q.put(ex)
        self.threads = [threading.Thread(target=work, args=(w,), daemon=True, name=f"minibatches-{w}")
                        for w in range(self.workers)]
        for th in self.threads:
            th.start()

    def __iter__(self):
        for j in range(len(self.items)):
            t0 = time.perf_counter()
            item = self.qs[j % self.workers].get()
            self.wait += time.perf_counter() - t0
            if isinstance(item, BaseException):
                self.close()
                raise item
            yield item

    def close(self) -> None:
        self.stop.set()
        for q in self.qs:                    # unblock workers waiting on a full queue
            try:
                while True:
                    q.get_nowait()
            except queue.Empty:
                pass


def entropy_coef_at(train, update: int) -> float:
    """Entropy bonus weight for a one-based global PPO update."""
    initial = train.entropy_coef
    final = getattr(train, "entropy_coef_final", None)
    if final is None or update <= train.entropy_decay_start:
        return initial
    if update >= train.entropy_decay_end:
        return final
    fraction = (update - train.entropy_decay_start) / (train.entropy_decay_end - train.entropy_decay_start)
    return initial + fraction * (final - initial)


class Learner:
    """Network, optimizer, EMA and version; `update(batch)` runs one PPO update and returns its metrics."""

    def __init__(self, cfg: Config, schema: Schema, spec: InputSpec, device: torch.device | str = "cpu"):
        if cfg.model.dropout != 0:
            raise ConfigError("model.dropout must be 0 for PPO training")
        self.cfg, self.schema, self.spec = cfg, schema, spec
        self.device = torch.device(device)
        self.net = PolicyValueNet(spec, cfg.model).to(self.device)
        self.opt = make_optimizer(self.net, cfg.train.lr, self.device)
        self.reward_fn = RewardFn(cfg.reward, schema)
        self.ema: dict[str, torch.Tensor] | None = None
        if cfg.train.ema_decay > 0:
            self.ema = {k: v.detach().float().clone() for k, v in self.net.state_dict().items() if torch.is_floating_point(v)}
        self.version = 0
        self.rng = np.random.default_rng(int(cfg.train.seed))
        self.skipped_total = 0

    # ---- state -----------------------------------------------------------------------------------
    def ema_state(self) -> dict[str, torch.Tensor] | None:
        """EMA as a full state dict (parameter dtypes); None when the EMA is off."""
        if self.ema is None:
            return None
        return {k: (self.ema[k].to(v.dtype) if k in self.ema else v).detach().cpu() for k, v in self.net.state_dict().items()}

    def load_ema(self, state: dict[str, torch.Tensor] | None) -> None:
        if self.ema is None:
            return
        cur = self.net.state_dict()
        for k in self.ema:
            src = state.get(k) if state is not None else None
            self.ema[k] = (src if src is not None and src.shape == cur[k].shape else cur[k]).detach().to(self.device, torch.float32).clone()

    def publish(self, path, extra: dict | None = None) -> None:
        publish_weights(path, self.version, self.net.state_dict(), self.ema_state(), extra)

    def _kl_stop(self, ep: torch.Tensor) -> bool:
        tk = self.cfg.train.target_kl
        if tk <= 0:
            return False
        k, nb = ep.tolist()
        return bool(nb) and k / nb > 1.5 * tk

    # ---- one update ------------------------------------------------------------------------------
    def update(self, batch: TrajBatch) -> dict:
        cfg, tc = self.cfg, self.cfg.train
        t0 = time.perf_counter()
        p = prepare(batch, self.version, cfg, self.reward_fn)
        t_prep = time.perf_counter() - t0
        net, dev = self.net, self.device
        attention = net.attention_layout(dev)
        acc = torch.zeros(7, device=dev, dtype=torch.float64)   # l_pi, l_v, entropy, kl, clip_frac, grad_norm, n
        skipped = torch.zeros((), device=dev)
        timing: dict = {}
        epochs_done = 0
        early_stop = False
        lo, hi = math.log1p(-tc.clip), math.log1p(tc.clip)
        entropy_coef = entropy_coef_at(tc, self.version + 1)
        net.train()
        t1 = time.perf_counter()
        if len(p.use):
            n_ep = max(1, tc.epochs)
            mbs = _Minibatches(self.spec, p, [self.rng.permutation(p.use) for _ in range(n_ep)], tc.minibatch, dev,
                               attention, workers=MB_WORKERS)
            ep = torch.zeros(2, device=dev, dtype=torch.float64)
            cur = 0
            try:
                for e, b, t in mbs:
                    if e != cur:                 # an epoch ended
                        epochs_done += 1
                        cur = e
                        if self._kl_stop(ep):
                            early_stop = True
                            break
                        ep.zero_()
                    logits, v = net(b)
                    lp_all = log_softmax(logits, b)
                    lp = log_prob(lp_all, b, t["a"])
                    d = lp - t["olp"]
                    A = t["adv"]
                    # Clip only where the minimum selects the constant branch.
                    # Overflow on the adverse, unclipped branch triggers guarded_step.
                    clipped = torch.where(A > 0, d.clamp(max=hi), d.clamp(min=lo))
                    l_pi = -(torch.where(A == 0, 0.0, clipped).exp() * A).mean()
                    l_v = F.mse_loss(v, t["ret"])
                    ent = -torch.zeros(b.n_steps, device=dev, dtype=lp_all.dtype).index_add(0, b.act_step, lp_all.exp() * lp_all)
                    ent_m = ent.mean()
                    loss = l_pi + tc.value_coef * l_v - entropy_coef * ent_m
                    self.opt.zero_grad(set_to_none=True)
                    loss.backward()
                    bad, gn = guarded_step(net, self.opt, tc.max_grad_norm)
                    skipped += bad
                    with torch.no_grad():
                        d = d.detach().double()
                        kl = (torch.expm1(d) - d).mean()
                        cf = ((d < lo) | (d > hi)).float().mean()
                        ok = 1.0 - bad
                        row = torch.stack([l_pi.detach(), l_v.detach(), ent_m.detach(), kl, cf,
                                           torch.nan_to_num(gn.float(), nan=0.0, posinf=0.0), torch.ones((), device=dev)])
                        keep = ok > 0                # a skipped minibatch may have NaN losses: leave it out entirely
                        acc += torch.where(keep, row.double(), 0.0)
                        ep += torch.where(keep, torch.stack([kl.double(), torch.ones((), device=dev, dtype=torch.float64)]), 0.0)
                else:
                    epochs_done += 1
            finally:
                mbs.close()
            timing["mb_wait"] = mbs.wait
        net.eval()
        a = acc.tolist()
        n_mb = max(a[6], 1.0)
        n_skip = int(skipped.item())
        self.skipped_total += n_skip
        t_ppo = time.perf_counter() - t1
        if not params_finite(net):
            raise FloatingPointError(f"parameters became non-finite in update {self.version + 1}")
        self.version += 1
        if self.ema is not None:
            d = ema_decay_at(tc.ema_decay, self.version)
            with torch.no_grad():
                for k, v in net.state_dict().items():
                    if k in self.ema:
                        self.ema[k].lerp_(v.detach().float(), 1.0 - d)
        u = p.use
        return {
            "loss_pi": a[0] / n_mb, "loss_v": a[1] / n_mb, "entropy": a[2] / n_mb, "approx_kl": a[3] / n_mb,
            "clip_frac": a[4] / n_mb, "grad_norm": a[5] / n_mb, "minibatches": int(a[6]), "skipped": n_skip,
            "epochs": epochs_done, "early_stop": early_stop, "entropy_coef": entropy_coef,
            "explained_variance": explained_variance(batch.value[u], p.ret[u]),
            "value_mean": float(batch.value[u].mean()) if len(u) else None,
            "return_mean": float(p.ret[u].mean()) if len(u) else None,
            "adv_std": float(p.adv[u].std()) if len(u) else None,
            "reward_per_traj": float(p.rewards.sum()) / max(int((batch.ended & (batch.ep_len > 0)).sum()), 1),
            "steps": batch.n_steps, "fresh_steps": int(len(u)), "stale_steps": int(batch.n_steps - len(u)),
            "segments": batch.n_cut,
            "dropped_games": p.dropped_games,
            "lag_mean": float((self.version - 1 - batch.version[u]).mean()) if len(u) else None,
            "t_prep": t_prep, "t_ppo": t_ppo, "t_mb_wait": timing.get("mb_wait", 0.0),
        }
