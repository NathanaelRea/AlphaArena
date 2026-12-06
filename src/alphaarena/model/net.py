# Adapted from AlphaDefect (https://github.com/hmty-CHEN/AlphaDefect-Public, MIT, (c) 2026 Qiyue Chen), python/sts2rl/model.py at 51b6ccb.
"""PolicyValueNet (PRD M1, M2) and ragged-action helpers.

Entities (M1). Each entity becomes a vector: its entity-type embedding + the embedding of its id in its
name list + a projection of its normalized float/bool fields + a projection of its categorical fields'
embeddings. Each `ref` field then adds a projection of the referenced entity's initial vector to the
referencing entity, and another projection of the referencing entity to the referenced one (a status
reaches the creature that has it, as AlphaDefect adds powers to their owner). One learned step token is
added per decision point. A pre-norm transformer encoder runs over each step's tokens; everything but the
attention runs on the packed tokens, and attention follows the batch's layout (batch.py: grouped, padded
or nested). The pooled state `g` is the mean of a step's encoder outputs.

Actions (M2). Each legal action is scored by an MLP of [action vector, g], where the action vector is its
action-type embedding + the embedding of its id + a projection of its action fields + for every filled
slot a per-(action type, slot) projection of the encoder output of the entity the slot points at.
Empty optional slots contribute nothing.

Value. An MLP of [g, privileged pool]. Privileged fields never reach the policy: per entity type, they
form P = bias + projections of the privileged fields (and of privileged refs' targets), gated by the
entity's encoder output, z = P * (1 + W h); z is averaged per step and type, summed over types and fed
only to the value head. P is exactly zero for types without privileged fields.

Checkpoints (M3). Every input-indexed weight is laid out by input name (`param_layout`): new names,
fields, action fields, action types, slots and entity types get zero weights when an old checkpoint is
loaded, so outputs do not change until training uses them. See checkpoint.py.
"""
from __future__ import annotations

import contextlib
import dataclasses
import re
import warnings
import weakref

import torch
import torch.nn as nn
import torch.nn.functional as F

from ..config import ModelConfig
from .batch import Batch, PackedFrames, to_batch
from .inputs import EntityInput, FieldInput, InputSpec

_LOG_NORMS = ("log1p", "symlog")


# ---- input transforms ---------------------------------------------------------------------------

class FieldNorm(nn.Module):
    """Applies each column's norm: x / scale, then sign(y) * log1p(|y|) for log1p / symlog."""

    def __init__(self, fields: tuple[FieldInput, ...]):
        super().__init__()
        self.register_buffer("scale", torch.tensor([f.norm.scale if f.norm.kind != "none" else 1.0 for f in fields],
                                                   dtype=torch.float32), persistent=False)
        self.register_buffer("is_log", torch.tensor([f.norm.kind in _LOG_NORMS for f in fields], dtype=torch.bool),
                             persistent=False)
        self.any_log = any(f.norm.kind in _LOG_NORMS for f in fields)

    def forward(self, x: torch.Tensor) -> torch.Tensor:
        y = x.float() / self.scale
        if self.any_log:
            y = torch.where(self.is_log, torch.sign(y) * torch.log1p(y.abs()), y)
        return y


class CatEncoder(nn.Module):
    """Categorical fields: one embedding table each (cat_dim wide), concatenated, projected to d."""

    def __init__(self, fields: tuple[FieldInput, ...], cat_dim: int, d: int):
        super().__init__()
        self.names = [f"f_{f.name}" for f in fields]
        self.cat = nn.ModuleDict({f"f_{f.name}": nn.Embedding(f.size, cat_dim) for f in fields})
        self.cat_proj = nn.Linear(cat_dim * len(fields), d, bias=False)

    def forward(self, x: torch.Tensor) -> torch.Tensor:
        embs = [self.cat[n](x[:, j]) for j, n in enumerate(self.names)]
        return self.cat_proj(embs[0] if len(embs) == 1 else torch.cat(embs, -1))


class EntityEncoder(nn.Module):
    """Per entity type: field projections, ref projections and the privileged projection."""

    def __init__(self, e: EntityInput, cfg: ModelConfig):
        super().__init__()
        d = cfg.d_model
        self.has_names = e.names is not None
        ff, cf, rf = e.float_fields, e.cat_fields, e.ref_fields
        self.num_norm = FieldNorm(ff) if ff else None
        self.num = nn.Linear(len(ff), d, bias=False) if ff else None
        self.cats = CatEncoder(cf, cfg.cat_dim, d) if cf else None
        self.ref_names = [f"f_{f.name}" for f in rf]
        self.ref_fwd = nn.ModuleDict({n: nn.Linear(d, d, bias=False) for n in self.ref_names})
        self.ref_bwd = nn.ModuleDict({n: nn.Linear(d, d, bias=False) for n in self.ref_names})
        self.has_priv = e.has_privileged
        pf, pc, pr = e.priv_float_fields, e.priv_cat_fields, e.priv_ref_fields
        self.priv_norm = FieldNorm(pf) if pf else None
        self.priv_num = nn.Linear(len(pf), d, bias=False) if pf else None
        self.priv_cats = CatEncoder(pc, cfg.cat_dim, d) if pc else None
        self.priv_ref_names = [f"f_{f.name}" for f in pr]
        self.priv_ref = nn.ModuleDict({n: nn.Linear(d, d, bias=False) for n in self.priv_ref_names})
        self.priv_bias = nn.Parameter(torch.zeros(d)) if self.has_priv else None

    def embed(self, eb, d: int, dtype: torch.dtype, device) -> torch.Tensor:
        e = torch.zeros(eb.n, d, dtype=dtype, device=device)
        if self.num is not None:
            e = e + self.num(self.num_norm(eb.x_float)).to(dtype)
        if self.cats is not None:
            e = e + self.cats(eb.x_cat).to(dtype)
        return e

    def privileged(self, eb, e0: torch.Tensor) -> torch.Tensor:
        p = self.priv_bias.to(e0.dtype).expand(eb.n, -1)
        if self.priv_num is not None:
            p = p + self.priv_num(self.priv_norm(eb.p_float)).to(e0.dtype)
        if self.priv_cats is not None:
            p = p + self.priv_cats(eb.p_cat).to(e0.dtype)
        for j, n in enumerate(self.priv_ref_names):
            p = p.index_add(0, eb.p_ref_src[j], self.priv_ref[n](e0.index_select(0, eb.p_ref_dst[j])).to(p.dtype))
        return p


# ---- encoder ------------------------------------------------------------------------------------

def attend(qkv: torch.Tensor, b: Batch, heads: int) -> torch.Tensor:
    """Self-attention within each step. qkv: [T, 3d] packed tokens -> [T, d]."""
    T, d3 = qkv.shape
    d = d3 // 3
    dh = d // heads
    if b.attention == "nested":
        x = qkv.index_select(0, b.nested_order).view(T, 3, heads, dh)
        if _NESTED_OK.get(qkv.device.type, qkv.device.type == "cuda"):
            try:
                lo, hi = b.nested_minmax
                q, k, v = (torch.nested.nested_tensor_from_jagged(x[:, j], b.nested_offsets, min_seqlen=lo, max_seqlen=hi)
                           .transpose(1, 2) for j in range(3))
                o = F.scaled_dot_product_attention(q, k, v).transpose(1, 2).values().reshape(T, d)
                _NESTED_OK[qkv.device.type] = True
                return o.index_select(0, b.nested_pos)
            except RuntimeError as ex:
                if _NESTED_OK.get(qkv.device.type):
                    raise
                warnings.warn(f"nested attention unavailable on {qkv.device.type} ({str(ex)[:120]}); padding instead")
                _NESTED_OK[qkv.device.type] = False
        return _attend_offsets(x, b.nested_offsets, b.nested_minmax[1]).index_select(0, b.nested_pos)
    outs = []
    for gather, mask in b.groups:
        B, L = gather.shape
        x = qkv.index_select(0, gather.reshape(-1)).view(B, L, 3, heads, dh).permute(2, 0, 3, 1, 4)
        o = F.scaled_dot_product_attention(x[0], x[1], x[2], attn_mask=mask)
        outs.append(o.transpose(1, 2).reshape(B * L, d))
    o = outs[0] if len(outs) == 1 else torch.cat(outs)
    return o.index_select(0, b.group_src)


_NESTED_OK: dict[str, bool] = {}


def _attend_offsets(x: torch.Tensor, offsets: torch.Tensor, max_len: int) -> torch.Tensor:
    """Fallback for nested batches where jagged SDPA is unavailable (CPU): pad every step to the longest.
    x: [T, 3, H, dh] in step-major order -> [T, d] in the same order."""
    T, _, H, dh = x.shape
    n = offsets.numel() - 1
    j = torch.arange(max_len, device=x.device)
    lens = offsets[1:] - offsets[:-1]
    valid = j[None, :] < lens[:, None]
    idx = (offsets[:-1, None] + j[None, :]).clamp(max=max(T - 1, 0))
    y = x.index_select(0, idx.reshape(-1)).view(n, max_len, 3, H, dh).permute(2, 0, 3, 1, 4)
    o = F.scaled_dot_product_attention(y[0], y[1], y[2], attn_mask=valid[:, None, None, :])
    return o.transpose(1, 2).reshape(n * max_len, H * dh)[valid.reshape(-1)]


class EncoderLayer(nn.Module):
    """Pre-norm transformer layer on packed tokens; attention per step via `attend`."""

    def __init__(self, d: int, heads: int, ff: int, dropout: float):
        super().__init__()
        self.heads = heads
        self.norm1 = nn.LayerNorm(d)
        self.qkv = nn.Linear(d, 3 * d)
        self.out = nn.Linear(d, d)
        self.norm2 = nn.LayerNorm(d)
        self.ff1 = nn.Linear(d, ff)
        self.ff2 = nn.Linear(ff, d)
        self.dropout = dropout

    def _pre(self, x: torch.Tensor) -> torch.Tensor:
        return self.qkv(self.norm1(x))

    def _post(self, x: torch.Tensor, o: torch.Tensor) -> torch.Tensor:
        x = x + F.dropout(self.out(o), self.dropout, self.training).to(x.dtype)
        h = F.dropout(F.gelu(self.ff1(self.norm2(x))), self.dropout, self.training)
        return x + F.dropout(self.ff2(h), self.dropout, self.training).to(x.dtype)

    def forward(self, x: torch.Tensor, b: Batch) -> torch.Tensor:
        if self in _COMPILED:
            return _compiled("layer_post", EncoderLayer._post)(self, x, attend(_compiled("layer_pre", EncoderLayer._pre)(self, x), b, self.heads))
        return self._post(x, attend(self._pre(x), b, self.heads))


class Head(nn.Module):
    def __init__(self, d_in: int, hidden: int, out_std: float | None = None):
        super().__init__()
        self.fc1 = nn.Linear(d_in, hidden)
        self.fc2 = nn.Linear(hidden, 1)
        if out_std is not None:
            nn.init.normal_(self.fc2.weight, std=out_std)
            nn.init.zeros_(self.fc2.bias)

    def _forward(self, x: torch.Tensor) -> torch.Tensor:
        return self.fc2(F.gelu(self.fc1(x))).squeeze(-1)

    def forward(self, x: torch.Tensor) -> torch.Tensor:
        if self in _COMPILED:
            return _compiled("head", Head._forward)(self, x)
        return self._forward(x)


# Modules whose per-token parts run through torch.compile (PolicyValueNet.compile_parts). Kept outside the
# modules so copies (EMA, deepcopy) and pickles stay plain eager modules.
_COMPILED: "weakref.WeakSet[nn.Module]" = weakref.WeakSet()
_COMPILED_FNS: dict[str, object] = {}
_COMPILE_KW: dict = {"dynamic": True}


def _compiled(name: str, fn):
    f = _COMPILED_FNS.get(name)
    if f is None:
        f = _COMPILED_FNS[name] = torch.compile(fn, **_COMPILE_KW)
    return f


# ---- the network --------------------------------------------------------------------------------

class PolicyValueNet(nn.Module):
    """forward(batch) -> (logits [N_a] one per legal action in batch order, value [n_steps])."""

    def __init__(self, spec: InputSpec, cfg: ModelConfig | None = None):
        super().__init__()
        cfg = cfg or ModelConfig()
        if cfg.d_model % cfg.n_heads:
            raise ValueError(f"model.d_model {cfg.d_model} must be divisible by model.n_heads {cfg.n_heads}")
        if cfg.attention not in ("auto", "grouped", "padded", "nested"):
            raise ValueError(f"model.attention {cfg.attention!r} not in (auto, grouped, padded, nested)")
        self.spec, self.cfg = spec, cfg
        d = self.d = cfg.d_model
        nd = cfg.name_dim or d
        # entities
        self.type_emb = nn.Embedding(len(spec.entities), d)
        self.ent_names = nn.Embedding(len(spec.entity_name_labels()), nd, padding_idx=0)
        self.ent_names_proj = nn.Linear(nd, d, bias=False) if cfg.name_dim else None
        self.ent = nn.ModuleDict({f"t_{e.name}": EntityEncoder(e, cfg) for e in spec.entities})
        self.step_token = nn.Parameter(torch.randn(d))
        self.layers = nn.ModuleList([EncoderLayer(d, cfg.n_heads, cfg.ff_mult * d, cfg.dropout) for _ in range(cfg.n_layers)])
        self.norm = nn.LayerNorm(d)
        # actions
        self.act_type_emb = nn.Embedding(len(spec.action_types), d)
        self.act_names = nn.Embedding(len(spec.action_name_labels()), nd, padding_idx=0)
        self.act_names_proj = nn.Linear(nd, d, bias=False) if cfg.name_dim else None
        self.act = nn.Module()
        af, ac = spec.action_float_fields, spec.action_cat_fields
        self.act.num_norm = FieldNorm(af) if af else None
        self.act.num = nn.Linear(len(af), d, bias=False) if af else None
        self.act.cats = CatEncoder(ac, cfg.cat_dim, d) if ac else None
        self.slot = nn.ModuleDict({f"a_{a.name}": nn.ModuleDict({f"s_{s.name}": nn.Linear(d, d, bias=False) for s in a.slots})
                                   for a in spec.action_types if a.slots})
        self._slots = [(f"a_{s.action_type}", f"s_{s.name}") for s in spec.slots]
        self.policy_head = Head(2 * d, cfg.head_hidden, out_std=0.01)
        # value
        self.priv_gate = nn.Linear(d, d)
        self.priv_out = nn.Linear(d, d)
        self.value_head = Head(2 * d, cfg.head_hidden)
        self._has_act_names = len(spec.action_name_labels()) > 1
        self._compile_checked = True
        if cfg.compile:
            self.compile_parts()

    # ---- layout for checkpoints ---------------------------------------------------------------
    def param_layout(self) -> dict[str, dict[int, list[str]]]:
        """For each parameter with axes indexed by named inputs: axis -> labels (see inputs.py for names)."""
        s, cd = self.spec, self.cfg.cat_dim
        lay: dict[str, dict[int, list[str]]] = {
            "type_emb.weight": {0: [e.key for e in s.entities]},
            "ent_names.weight": {0: s.entity_name_labels()},
            "act_type_emb.weight": {0: [a.key for a in s.action_types]},
            "act_names.weight": {0: s.action_name_labels()},
        }

        def cats(prefix: str, attr: str, fields: tuple[FieldInput, ...]):
            if fields:
                lay[f"{prefix}{attr}.cat_proj.weight"] = {1: [f"{f.key}#{j}" for f in fields for j in range(cd)]}
                for f in fields:
                    lay[f"{prefix}{attr}.cat.f_{f.name}.weight"] = {0: f.value_labels(s.name_lists)}

        for e in s.entities:
            p = f"ent.t_{e.name}."
            if e.float_fields:
                lay[p + "num.weight"] = {1: [f.key for f in e.float_fields]}
            cats(p, "cats", e.cat_fields)
            if e.priv_float_fields:
                lay[p + "priv_num.weight"] = {1: [f.key for f in e.priv_float_fields]}
            cats(p, "priv_cats", e.priv_cat_fields)
        if s.action_float_fields:
            lay["act.num.weight"] = {1: [f.key for f in s.action_float_fields]}
        cats("act.", "cats", s.action_cat_fields)
        return lay

    @staticmethod
    def new_param_init(name: str) -> str | None:
        """How a parameter missing from an old checkpoint starts: "zero" (it reads a new input, so zero keeps
        outputs unchanged), "fresh" (a new categorical table; its projection columns start at zero) or None
        (a structural parameter: a checkpoint without it does not fit this network)."""
        if re.search(r"\.cat\.f_[a-z0-9_]+\.weight$", name):
            return "fresh"
        if name.startswith(("ent.", "act.", "slot.")):
            return "zero"
        return None

    def shape_config(self) -> dict:
        c = self.cfg
        return {"d_model": c.d_model, "n_layers": c.n_layers, "n_heads": c.n_heads, "ff_mult": c.ff_mult,
                "name_dim": c.name_dim, "cat_dim": c.cat_dim, "head_hidden": c.head_hidden}

    # ---- forward ------------------------------------------------------------------------------
    def attention_layout(self, device: torch.device | str | None = None) -> str:
        """The batch layout `make_batch` uses: model.attention, with auto -> grouped. Nested (varlen) attention
        is used only when asked for, and only where it is supported (batch.nested_supported): on ROCm it
        faults the GPU, and `alphaarena check-gpu` probes it in a subprocess before you opt in."""
        a = self.cfg.attention
        return "grouped" if a == "auto" else a

    def make_batch(self, packed: PackedFrames, device: torch.device | str | None = None, **kw) -> Batch:
        device = device if device is not None else next(self.parameters()).device
        kw.setdefault("attention", self.attention_layout(device))
        return to_batch(self.spec, packed, device, **kw)

    def _autocast(self, device: torch.device):
        if self.cfg.bf16 and device.type == "cuda":
            return torch.autocast("cuda", dtype=torch.bfloat16)
        return contextlib.nullcontext()

    def forward(self, b: Batch) -> tuple[torch.Tensor, torch.Tensor]:
        if not self._compile_checked and self.compiled:
            self._check_compiled(b)
        with self._autocast(self.step_token.device):
            logits, value = self._forward(b)
        return logits.float(), value.float()

    def encode(self, b: Batch) -> tuple[torch.Tensor, torch.Tensor, torch.Tensor]:
        """(e0 [T_ent, d] initial entity vectors, h [T, d] encoder outputs, g [n_steps, d] pooled state)."""
        d, dev = self.d, self.step_token.device
        dt = self.step_token.dtype
        parts = []
        for t, (enc, eb) in enumerate(zip(self.ent.values(), b.ent)):
            e = enc.embed(eb, d, dt, dev) + self.type_emb.weight[t]
            if enc.has_names:
                ne = self.ent_names(eb.name_row)
                e = e + (self.ent_names_proj(ne) if self.ent_names_proj is not None else ne).to(dt)
            parts.append(e)
        e0 = torch.cat(parts) if parts else torch.zeros(0, d, dtype=dt, device=dev)
        e1 = e0
        for enc, eb in zip(self.ent.values(), b.ent):
            for j, n in enumerate(enc.ref_names):
                src, dst = eb.ref_src[j], eb.ref_dst[j]
                e1 = e1.index_add(0, src, enc.ref_fwd[n](e0.index_select(0, dst)).to(dt))
                e1 = e1.index_add(0, dst, enc.ref_bwd[n](e0.index_select(0, src)).to(dt))
        x = torch.cat([e1, self.step_token.expand(b.n_steps, d)])
        for layer in self.layers:
            x = layer(x, b)
        h = self.norm(x)
        g = torch.zeros(b.n_steps, d, dtype=h.dtype, device=dev).index_add(0, b.tok_step, h) * b.tok_inv_count[:, None].to(h.dtype)
        return e0, h, g

    def _forward(self, b: Batch) -> tuple[torch.Tensor, torch.Tensor]:
        e0, h, g = self.encode(b)
        return self.policy_logits(b, h, g), self.value_from(b, e0, h, g)

    def policy_logits(self, b: Batch, h: torch.Tensor, g: torch.Tensor) -> torch.Tensor:
        a = self.act_type_emb(b.act_type)
        dt = a.dtype
        if self._has_act_names:
            ne = self.act_names(b.act_name_row)
            a = a + (self.act_names_proj(ne) if self.act_names_proj is not None else ne).to(dt)
        if self.act.num is not None:
            a = a + self.act.num(self.act.num_norm(b.act_float)).to(dt)
        if self.act.cats is not None:
            a = a + self.act.cats(b.act_cat).to(dt)
        for p, (an, sn) in enumerate(self._slots):
            a = a.index_add(0, b.slot_act[p], self.slot[an][sn](h.index_select(0, b.slot_tgt[p])).to(dt))
        z = torch.cat([a, g.index_select(0, b.act_step).to(dt)], -1)
        return self.policy_head(z)

    def value_from(self, b: Batch, e0: torch.Tensor, h: torch.Tensor, g: torch.Tensor) -> torch.Tensor:
        priv = torch.zeros(b.n_steps, self.d, dtype=e0.dtype, device=e0.device)
        for t, (enc, eb) in enumerate(zip(self.ent.values(), b.ent)):
            if not enc.has_priv or eb.n == 0:
                continue
            base = b.ent_base[t]
            p = enc.privileged(eb, e0)
            z = p * (1 + self.priv_gate(h[base:base + eb.n]).to(p.dtype))
            priv = priv + torch.zeros_like(priv).index_add(0, eb.step, z) * eb.inv_count[:, None].to(z.dtype)
        x = torch.cat([g.to(priv.dtype), self.priv_out(priv).to(priv.dtype)], -1)
        return self.value_head(x)

    # ---- torch.compile ------------------------------------------------------------------------
    @property
    def compiled(self) -> bool:
        return self in _COMPILED

    def compile_parts(self) -> bool:
        """Run the per-token parts (layer pre/post blocks, heads) through torch.compile with dynamic shapes;
        attention and the ragged gathers stay eager. The next forward compares compiled and eager outputs
        and falls back to eager (with a warning) if compiling fails or disagrees. Returns False if
        torch.compile is unavailable."""
        if not hasattr(torch, "compile"):
            return False
        for m in (self, self.policy_head, self.value_head, *self.layers):
            _COMPILED.add(m)
        self._compile_checked = False
        return True

    def uncompile(self) -> None:
        for m in (self, self.policy_head, self.value_head, *self.layers):
            _COMPILED.discard(m)

    def _check_compiled(self, b: Batch) -> None:
        self._compile_checked = True
        try:
            with torch.no_grad(), self._autocast(self.step_token.device):
                lc, vc = self._forward(b)
            self.uncompile()
            with torch.no_grad(), self._autocast(self.step_token.device):
                le, ve = self._forward(b)
            tol = 5e-2 if self.cfg.bf16 else 1e-3
            ok = bool(torch.isfinite(lc).all() and torch.isfinite(vc).all()) and \
                torch.allclose(lc.float(), le.float(), atol=tol, rtol=tol) and torch.allclose(vc.float(), ve.float(), atol=tol, rtol=tol)
            if not ok:
                warnings.warn("torch.compile output differs from eager; running eager")
                return
            self.compile_parts()
            self._compile_checked = True
        except Exception as ex:
            warnings.warn(f"torch.compile failed ({type(ex).__name__}: {str(ex)[:200]}); running eager")
            self.uncompile()


# ---- ragged-action helpers ------------------------------------------------------------------------
# Actions of all steps are packed: step of action i is batch.act_step[i]; step s owns actions
# act_off[s] .. act_off[s+1]-1. Everything is vectorized with scatter/index_add.

def segment_max(x: torch.Tensor, b: Batch) -> torch.Tensor:
    """[n_steps] max of x per step (-inf for steps without actions)."""
    out = torch.full((b.n_steps,), float("-inf"), dtype=x.dtype, device=x.device)
    return out.scatter_reduce(0, b.act_step, x, "amax", include_self=True)


def log_softmax(logits: torch.Tensor, b: Batch) -> torch.Tensor:
    """Per-step log-softmax of packed logits -> [N_a] log-probabilities (exp sums to 1 within each step)."""
    x = logits.float()
    m = segment_max(x.detach(), b).clamp(min=-1e30)
    z = x - m.index_select(0, b.act_step)
    s = torch.zeros(b.n_steps, dtype=x.dtype, device=x.device).index_add(0, b.act_step, z.exp())
    return z - s.clamp(min=1e-30).log().index_select(0, b.act_step)


def entropy(logits: torch.Tensor, b: Batch) -> torch.Tensor:
    """[n_steps] entropy of each step's action distribution (0 for steps without actions)."""
    lp = log_softmax(logits, b)
    return -torch.zeros(b.n_steps, dtype=lp.dtype, device=lp.device).index_add(0, b.act_step, lp.exp() * lp)


def segment_argmax(x: torch.Tensor, b: Batch) -> torch.Tensor:
    """[n_steps] index within the step of the largest x (first on ties; -1 for steps without actions)."""
    n_a = x.shape[0]
    m = segment_max(x, b)
    idx = torch.arange(n_a, device=x.device)
    cand = torch.where(x == m.index_select(0, b.act_step), idx, torch.full_like(idx, n_a))
    first = torch.full((b.n_steps,), n_a, dtype=idx.dtype, device=x.device).scatter_reduce(0, b.act_step, cand, "amin", include_self=True)
    return torch.where(first < n_a, first - b.act_off[:-1], torch.full_like(first, -1))


def log_prob(logp: torch.Tensor, b: Batch, chosen: torch.Tensor) -> torch.Tensor:
    """[n_steps] log-probability of the chosen action (index within each step; -1 gives 0) from packed log-probs."""
    if logp.numel() == 0:
        return torch.zeros(chosen.shape, dtype=logp.dtype, device=logp.device)
    g = (b.act_off[:-1] + chosen.clamp(min=0)).clamp(max=logp.shape[0] - 1)
    return torch.where(chosen >= 0, logp.index_select(0, g), torch.zeros((), dtype=logp.dtype, device=logp.device))


def sample(logits: torch.Tensor, b: Batch, temperature: float = 1.0, greedy: bool = False,
           generator: torch.Generator | None = None) -> tuple[torch.Tensor, torch.Tensor]:
    """Pick one action per step -> (index within the step [n_steps], log-prob [n_steps]).

    Sampling uses the Gumbel-max trick on logits / temperature; the returned log-prob is that of the
    distribution actually sampled from (the behaviour policy for PPO). Greedy picks the argmax and returns
    its log-prob under the untempered policy. Steps without actions get index -1 and log-prob 0."""
    x = logits.detach().float()
    if greedy:
        choice = segment_argmax(x, b)
        return choice, log_prob(log_softmax(x, b), b, choice)
    t = max(float(temperature), 1e-6)
    xs = x / t
    u = torch.rand(x.shape, device=x.device, generator=generator).clamp_(1e-12, 1 - 1e-7)
    choice = segment_argmax(xs - torch.log(-torch.log(u)), b)
    return choice, log_prob(log_softmax(xs, b), b, choice)


def build_net(spec: InputSpec, cfg: ModelConfig | None = None, device: torch.device | str | None = None) -> PolicyValueNet:
    net = PolicyValueNet(spec, dataclasses.replace(cfg) if cfg is not None else None)
    return net.to(device) if device is not None else net
