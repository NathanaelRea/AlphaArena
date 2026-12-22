# Adapted from AlphaDefect (https://github.com/hmty-CHEN/AlphaDefect-Public, MIT, (c) 2026 Qiyue Chen), python/sts2rl/model.py at 51b6ccb.
from std.sys import has_accelerator, stderr
from std.math import sqrt, log, exp, isfinite, round
from alphaarena.data import Json, Frame, Entities, Rng, Args, now, write_text
from max.algorithm import parallelize
from .gpu import (
    DeviceContext,
    GpuEngine,
    GpuPlan,
    GpuLayout,
    limit_device_memory,
    DEFAULT_MEMORY_MB,
    host_copy,
    H_X0,
    H_ACT,
    H_ROWS,
    H_POOLED,
    H_LOGITS,
    H_DROWS,
    H_DPOOLED,
    H_DLOG,
)
from .checkpoint import Stream, temp_checkpoint, replace_checkpoint, remove_temp
from .tape import Tape, Vec, Parameter, zeros, transpose, add_into


@fieldwise_init
struct Projection(ImplicitlyCopyable, Movable):
    var w: Int
    var b: Int


@fieldwise_init
struct FieldInput(Copyable, Movable):
    var column: Int
    var kind: String
    var norm: String
    var scale: Float32
    var target: Int
    var privileged: Bool
    var projection: Projection
    var rows: List[Int]
    var reverse: Projection


@fieldwise_init
struct Owner(Copyable, Movable):
    var tag: Int
    var names: List[Int]
    var width: Int
    var fields: List[FieldInput]
    var slots: List[FieldInput]
    var private_bias: Int


@fieldwise_init
struct Layer(ImplicitlyCopyable, Movable):
    var norm1: Projection
    var qkv: Projection
    var out_proj: Projection
    var norm2: Projection
    var ff1: Projection
    var ff2: Projection


@fieldwise_init
struct Head(ImplicitlyCopyable, Movable):
    var hidden: Projection
    var output: Projection


@fieldwise_init
struct Forward(Movable):
    """One decision's output nodes and the activations needed for its gradient.
    """

    var tape: Tape
    var ids: Tuple[Int, Int]
    """The node holding every action's logit, and the value node."""
    var value_shift: Float32
    var value_scale: Float32
    """The value is `value_shift + value_scale * ` the value node (see `Net.value_norm`)."""

    def outputs(self) -> Tuple[List[Float32], Float32]:
        return (
            self.tape.nodes[self.ids[0]].value.copy(),
            self.value_shift
            + self.value_scale * self.tape.nodes[self.ids[1]].value[0],
        )


comptime FramePointer = Pointer[Frame, ImmutAnyOrigin]


def frame_pointer(frame: Frame) -> FramePointer:
    """A pointer to `frame` for `Net.forward_batch`. The frame must outlive the batch.
    """
    return (
        Pointer(to=frame)
        .unsafe_mut_cast[False]()
        .unsafe_origin_cast[ImmutAnyOrigin]()
    )


@fieldwise_init
struct StagedFrame(Copyable, Movable):
    """One frame of a device batch: the tape of its CPU part and the nodes the device part
    connects to."""

    var tape: Tape
    var starts: List[Int]
    var initial: Int
    var input: Int
    """The transformer's input rows."""
    var actions: Int
    """The action rows before their slots, or -1 for a frame without actions."""
    var leaf: Int
    """The final tokens as a constant node. The node after it is their mean."""
    var value: Int


struct Staged(Movable):
    """The result of `Net.forward_batch`."""

    var frames: List[StagedFrame]
    var logits: List[List[Float32]]
    var values: List[Float32]
    var value_scale: Float32

    def __init__(out self, count: Int):
        self.frames = List[StagedFrame](
            length=count, fill=StagedFrame(Tape(False), [], 0, 0, -1, 0, 0)
        )
        self.logits = List[List[Float32]](length=count, fill=List[Float32]())
        self.values = List[Float32](length=count, fill=0)
        self.value_scale = 1


struct Net(Movable):
    """The entity transformer. Code that writes `params` directly, rather than through `update`
    or `load`, must call `refresh` before the next forward pass."""

    var params: List[Parameter]
    var grads: List[Vec]
    """Gradient accumulators, one per parameter (same layout as `params`)."""
    var widths: List[Int]
    """Input width of each linear weight; 0 for other parameters."""
    var transposed: List[Vec]
    """Each linear weight transposed (input-major), for the CPU matrix products."""
    var ema: List[Vec]
    var rng: Rng
    var step_count: Int
    var d: Int
    var heads: Int
    var name_width: Int
    var cat_width: Int
    var dropout: Float32
    var slots: Int
    var action_width: Int
    var step_token: Int
    var entities: List[Owner]
    var actions: List[Owner]
    var layers: List[Layer]
    var norm: Projection
    var entity_name_proj: Projection
    var action_name_proj: Projection
    var gate: Projection
    var private_out: Projection
    var policy: Head
    var value: Head
    var value_norm: Int
    """Parameter holding the value head's target mean, standard deviation and update count.
    The head predicts (value - mean) / std; it stays (0, 1) unless train.value_norm is on."""
    var shape: String
    var signatures: Json
    var gpu: Optional[GpuEngine]
    """The batched device engine (`forward_batch`), when the network's device is a GPU."""
    var device: String

    def __init__(out self, schema: Json, cfg: Json, device: String = "") raises:
        var m = cfg["model"]
        var d = m["d_model"].i(128)
        var heads = m["n_heads"].i(4)
        var ff = m["ff_mult"].i(2)
        var hidden = m["head_hidden"].i(256)
        var layers = m["n_layers"].i(3)
        var name_width = m["name_dim"].i()
        var cat_width = m["cat_dim"].i(16)
        var dropout = Float32(m["dropout"].f())
        if (
            heads < 1
            or d < 1
            or d % heads != 0
            or ff < 1
            or hidden < 1
            or layers < 0
            or name_width < 0
            or cat_width < 1
            or dropout < 0
            or dropout >= 1
        ):
            raise Error("Invalid model dimensions or dropout")
        var raw_entities = schema["entity_types"]
        var raw_actions = schema["action_types"]
        var action_fields = schema["action_fields"]
        self.gpu = None
        self.device = (
            cfg.path("train.device").s("auto") if device == "" else device
        )
        check_device(self.device)
        self.params = []
        self.grads = []
        self.widths = []
        self.transposed = []
        self.ema = []
        self.rng = Rng(cfg.path("train.seed").i())
        self.step_count = 0
        self.d = d
        self.heads = heads
        self.name_width = name_width or d
        self.cat_width = cat_width
        self.dropout = dropout
        self.slots = 0
        self.action_width = len(action_fields)
        self.step_token = -1
        self.entities = []
        self.actions = []
        self.layers = []
        self.norm = Projection(-1, -1)
        self.entity_name_proj = Projection(-1, -1)
        self.action_name_proj = Projection(-1, -1)
        self.gate = Projection(-1, -1)
        self.private_out = Projection(-1, -1)
        self.policy = Head(Projection(-1, -1), Projection(-1, -1))
        self.value = Head(Projection(-1, -1), Projection(-1, -1))
        self.value_norm = -1
        self.shape = String(
            d,
            "/",
            heads,
            "/",
            ff,
            "/",
            hidden,
            "/",
            layers,
            "/",
            name_width,
            "/",
            cat_width,
        )
        self.signatures = Json.obj()
        self.signatures.set("game", schema["game"])
        var types = Dict[String, Int]()
        for i in range(len(raw_entities)):
            types[raw_entities[i]["name"].s()] = i
        var name_lists = schema["name_lists"]
        var shared = Dict[String, Int]()
        var seen = Dict[String, Bool]()
        var disabled = cfg.path("hints.disable_groups")
        var overrides = m["fields"]
        for i in range(len(raw_entities)):
            var row = raw_entities[i]
            var name = row["name"].s()
            self.signatures.set("entity_type:" + name, row["names"])
            var tag = self.param("entity_type:" + name, d, 0.2)
            var ids = self.make_names(
                shared, "entity", row["names"].s(), name_lists
            )
            var raw = row["fields"]
            var fields = self.make_fields(
                raw,
                name,
                name_lists,
                types,
                disabled,
                overrides,
                seen,
                m["privileged_critic"].b(True),
            )
            var p = -1
            for j in range(len(fields)):
                if fields[j].privileged:
                    p = self.param("private_bias:" + name, d)
                    break
            self.entities.append(Owner(tag, ids^, len(raw), fields^, [], p))
        var act_fields = self.make_fields(
            action_fields,
            "actions",
            name_lists,
            types,
            disabled,
            overrides,
            seen,
        )
        for i in range(len(raw_actions)):
            var row = raw_actions[i]
            var name = row["name"].s()
            self.signatures.set("action_type:" + name, row["names"])
            var tag = self.param("action_type:" + name, d, 0.2)
            var ids = self.make_names(
                shared, "action", row["names"].s(), name_lists
            )
            var rs = row["slots"]
            self.slots = max(self.slots, len(rs))
            var slots = List[FieldInput]()
            for j in range(len(rs)):
                var slot_key = "slot:" + name + "." + rs[j]["name"].s()
                self.signatures.set(slot_key, rs[j]["target"])
                var p = self.linear(slot_key, d, d, False)
                slots.append(
                    FieldInput(
                        j,
                        "ref",
                        "",
                        1,
                        types[rs[j]["target"].s()],
                        False,
                        p,
                        [],
                        Projection(-1, -1),
                    )
                )
            self.actions.append(
                Owner(
                    tag, ids^, len(action_fields), act_fields.copy(), slots^, -1
                )
            )
        for key in overrides.keys():
            if key not in seen and not key.startswith("actions.la_"):
                raise Error("Unknown model field " + key)
        self.step_token = self.param("step_token", d, 0.2)
        if name_width != 0:
            self.entity_name_proj = self.linear(
                "entity_name_proj", name_width, d, False
            )
            self.action_name_proj = self.linear(
                "action_name_proj", name_width, d, False
            )
        for i in range(layers):
            var p = String("layer.", i, ".")
            self.layers.append(
                Layer(
                    self.make_norm(p + "norm1"),
                    self.linear(p + "qkv", d, 3 * d),
                    self.linear(p + "out", d, d),
                    self.make_norm(p + "norm2"),
                    self.linear(p + "ff1", d, ff * d),
                    self.linear(p + "ff2", ff * d, d),
                )
            )
        self.norm = self.make_norm("norm")
        self.gate = self.linear("priv_gate", d, d)
        self.private_out = self.linear("priv_out", d, d)
        self.policy = Head(
            self.linear("policy.hidden", 2 * d, hidden),
            self.linear("policy.output", hidden, 1, spread=0.01),
        )
        self.value = Head(
            self.linear("value.hidden", 2 * d, hidden),
            self.linear("value.output", hidden, 1),
        )
        self.value_norm = self.param("value_norm", 3)
        self.params[self.value_norm].value[1] = 1
        for i in range(len(self.params)):
            self.ema.append(self.params[i].value.copy())
        self.refresh()
        self.gpu = open_device(self.device, self.plan())

    def param(
        mut self,
        name: String,
        size: Int,
        spread: Float32 = 0,
        center: Float32 = 0,
    ) -> Int:
        var w = zeros(size)
        for i in range(size):
            w[i] = center
            if spread != 0:
                w[i] += spread * Float32(2 * self.rng.uniform() - 1)
        self.params.append(Parameter(name.copy(), w^, zeros(size), zeros(size)))
        self.grads.append(zeros(size))
        self.widths.append(0)
        self.transposed.append(Vec())
        return len(self.params) - 1

    def linear(
        mut self,
        name: String,
        cols: Int,
        rows: Int,
        bias: Bool = True,
        spread: Float32 = -1,
    ) -> Projection:
        var init = spread if spread >= 0 else 1 / sqrt(Float32(cols))
        var w = self.param(name + ".weight", cols * rows, init)
        self.widths[w] = cols
        return Projection(w, self.param(name + ".bias", rows) if bias else -1)

    def refresh(mut self):
        """Recompute `transposed` from the current weights."""
        for i in range(len(self.params)):
            var cols = self.widths[i]
            if cols > 0:
                self.transposed[i] = transpose(
                    self.params[i].value,
                    len(self.params[i].value) // cols,
                    cols,
                )
        if self.gpu:
            self.gpu.value().dirty = True

    def value_stats(self) -> Tuple[Float64, Float64, Float64]:
        """The value head's target mean, standard deviation and update count."""
        ref v = self.params[self.value_norm].value
        return (Float64(v[0]), Float64(v[1]), Float64(v[2]))

    def renormalize_value(mut self, mean: Float64, std: Float64):
        """Make the value head predict (value - mean) / std from now on, rescaling its output
        layer (PopArt) so that neither the weights nor their moving average change any
        prediction."""
        var w = self.value.output.w
        var b = self.value.output.b
        var s = self.value_norm
        var weight = self.params[w].value.copy()
        var bias = self.params[b].value.copy()
        var stats = self.params[s].value.copy()
        _rescale_output(weight, bias, stats, mean, std)
        self.params[w].value = weight^
        self.params[b].value = bias^
        self.params[s].value = stats^
        var shadow_weight = self.ema[w].copy()
        var shadow_bias = self.ema[b].copy()
        var shadow_stats = self.ema[s].copy()
        _rescale_output(shadow_weight, shadow_bias, shadow_stats, mean, std)
        self.ema[w] = shadow_weight^
        self.ema[b] = shadow_bias^
        self.ema[s] = shadow_stats^
        self.refresh()

    def make_norm(mut self, name: String) -> Projection:
        return Projection(
            self.param(name + ".weight", self.d, center=1),
            self.param(name + ".bias", self.d),
        )

    def make_names(
        mut self,
        mut shared: Dict[String, Int],
        owner: String,
        key: String,
        lists: Json,
    ) raises -> List[Int]:
        var result = List[Int]()
        var names = lists[key]
        for i in range(len(names)):
            var label = owner + ".name:" + key + ":" + names[i].s()
            if label not in shared:
                shared[label] = self.param(label, self.name_width, 0.2)
            result.append(shared[label])
        return result^

    def make_fields(
        mut self,
        raw: Json,
        owner: String,
        lists: Json,
        types: Dict[String, Int],
        disabled: Json,
        overrides: Json,
        mut seen: Dict[String, Bool],
        keep_private: Bool = True,
    ) raises -> List[FieldInput]:
        """`keep_private = False` (model.privileged_critic = false) drops privileged fields.
        """
        var fields = List[FieldInput]()
        for j in range(len(raw)):
            var f = raw[j]
            var key = owner + "." + f["name"].s()
            seen[key] = True
            var ov = overrides[key]
            var parameter = "field:" + key
            var hint = f["hint_group"].s()
            var drop = ov["drop"].b()
            for i in range(len(disabled)):
                drop = drop or (hint != "" and hint == disabled[i].s())
            drop = drop or (not keep_private and f["privileged"].b())
            if drop:
                continue
            var kind = f["kind"].s()
            var target = -1
            var rows = List[Int]()
            var rev = Projection(-1, -1)
            var proj: Projection
            var raw_norm = f["norm"]
            var default_norm = (
                "symlog" if kind == "float"
                and raw_norm.kind() == "null" else "none"
            )
            var norm = raw_norm.s(raw_norm["kind"].s(default_norm))
            var scale = Float32(raw_norm["scale"].f(1))
            var priv = f["privileged"].b()
            var signature = Json.obj()
            signature.set("kind", f["kind"])
            signature.set("target", f["target"])
            signature.set("names", f["names"])
            signature.set("privileged", Json(priv))
            if kind == "cat" and not f.has("names"):
                signature.set("size", f["size"])
            self.signatures.set(parameter, signature)
            if kind == "ref":
                target = types[f["target"].s()]
                proj = self.linear(parameter + ".ref", self.d, self.d, False)
                if not priv:
                    rev = self.linear(
                        parameter + ".reverse", self.d, self.d, False
                    )
            elif kind == "cat":
                var names = lists[f["names"].s()]
                var size = len(names) if f.has("names") else f["size"].i()
                for k in range(size):
                    var label = names[k].s() if len(names) else String(k)
                    rows.append(
                        self.param(parameter + "=" + label, self.cat_width, 0.2)
                    )
                proj = self.linear(
                    parameter + ".cat", self.cat_width, self.d, False
                )
            else:
                proj = self.linear(parameter + ".num", 1, self.d, False, 0.1)
            if ov.has("norm") or ov.has("scale"):
                if kind == "ref" or kind == "cat":
                    raise Error("Cannot normalize " + key)
                var new_norm = ov["norm"].s(norm)
                if new_norm != norm:
                    scale = 1
                norm = new_norm
                scale = Float32(ov["scale"].f(Float64(scale)))
                if norm == "none" and ov.has("scale"):
                    norm = "scale"
                if scale <= 0 or (
                    norm != "none"
                    and norm != "scale"
                    and norm != "log1p"
                    and norm != "symlog"
                ):
                    raise Error("Invalid normalization for " + key)
            fields.append(
                FieldInput(
                    j, kind^, norm^, scale, target, priv, proj, rows^, rev
                )
            )
        return fields^

    def affine(self, mut t: Tape, x: Int, p: Projection) -> Int:
        return t.dense(self.params, x, p.w, p.b)

    def features(
        self,
        mut t: Tape,
        node: Int,
        raw: Vec,
        start: Int,
        fields: List[FieldInput],
        priv: Bool,
    ) -> Int:
        var x = node
        for i in range(len(fields)):
            ref f = fields[i]
            if f.privileged != priv or f.kind == "ref":
                continue
            var v = raw[start + f.column]
            var y: Int
            if f.kind == "cat":
                if len(f.rows) == 0:
                    continue
                var id = min(max(0, Int(round(v))), len(f.rows) - 1)
                y = t.weight(self.params, f.rows[id])
            else:
                if f.norm != "none":
                    v /= f.scale
                if f.norm == "log1p" or f.norm == "symlog":
                    var sign: Float32 = -1 if v < 0 else 1
                    v = sign * log(1 + abs(v))
                var scalar = Vec()
                scalar.append(v)
                y = t.push(scalar^)
            x = t.plus(x, self.affine(t, y, f.projection))
        return x

    def drop(self, mut t: Tape, x: Int, mut rng: Rng) -> Int:
        if not t.dropout or self.dropout == 0:
            return x
        var mask = zeros(len(t.nodes[x].value))
        for i in range(len(mask)):
            if rng.uniform() >= Float64(self.dropout):
                mask[i] = 1 / (1 - self.dropout)
        var m = t.push(mask^)
        return t.times(x, m)

    def project(self, mut t: Tape, x: Int, p: Projection, cols: Int) -> Int:
        """The linear layer `p` applied to every `cols`-wide row of node `x`."""
        return t.linear_rows(
            self.params, x, p.w, p.b, cols, self.transposed[p.w]
        )

    def encode_layer(
        self,
        mut t: Tape,
        x: Int,
        layer: Layer,
        mut rng: Rng,
    ) -> Int:
        """One pre-norm transformer layer over `x`, a node holding every token as a row.
        """
        var d = self.d
        var h = t.norm_rows(self.params, x, layer.norm1.w, layer.norm1.b, d)
        var qkv = self.project(t, h, layer.qkv, d)
        var context = t.attention_rows(qkv, d, self.heads)
        var message = self.project(t, context, layer.out_proj, d)
        var residual = t.plus(x, self.drop(t, message, rng))
        var normalized = t.norm_rows(
            self.params, residual, layer.norm2.w, layer.norm2.b, d
        )
        var hidden = self.drop(
            t, t.gelu(self.project(t, normalized, layer.ff1, d)), rng
        )
        var output = self.project(
            t, hidden, layer.ff2, self.widths[layer.ff2.w]
        )
        return t.plus(residual, self.drop(t, output, rng))

    def head(self, mut t: Tape, x: Int, h: Head) -> Int:
        var a = t.gelu(self.affine(t, x, h.hidden))
        return self.affine(t, a, h.output)

    def embed(
        self,
        mut t: Tape,
        tags: List[Int],
        names: List[Int],
        fields: List[FieldInput],
        raw: Vec,
        width: Int,
        name_proj: Projection,
    ) raises -> Int:
        """Input embeddings of `len(tags)` rows (entities or actions) as one n x d node.

        Row i is its type tag `tags[i]`, plus its projected name parameter `names[i]` (none if
        negative), plus the projections of its public scalar and categorical fields, read from
        `raw[i * width + column]`. Reference fields are left to the caller.
        """
        var count = len(tags)
        var x = t.gather_params(self.params, tags)
        var named = List[Int]()
        var name_rows = List[Int]()
        for i in range(count):
            if names[i] >= 0:
                named.append(i)
                name_rows.append(names[i])
        if len(named) > 0:
            var y = t.gather_params(self.params, name_rows)
            if name_proj.w >= 0:
                y = self.project(t, y, name_proj, self.name_width)
            x = t.plus(x, y) if len(named) == count else t.scatter_rows(
                x, y, named, self.d
            )
        var scalars = List[Int]()
        for f in range(len(fields)):
            ref field = fields[f]
            if (
                not field.privileged
                and field.kind != "ref"
                and field.kind != "cat"
            ):
                scalars.append(f)
        if len(scalars) > 0:
            # Scalar fields: an n x fields matrix of normalized values times the stacked
            # projections (each d x 1, so one row of d).
            var values = zeros(count * len(scalars))
            var weights = List[Int]()
            for j in range(len(scalars)):
                ref field = fields[scalars[j]]
                weights.append(field.projection.w)
                var scaled = field.norm != "none"
                var logarithm = field.norm == "log1p" or field.norm == "symlog"
                for i in range(count):
                    var v = raw[i * width + field.column]
                    if scaled:
                        v /= field.scale
                    if logarithm:
                        var sign: Float32 = -1 if v < 0 else 1
                        v = sign * log(1 + abs(v))
                    values[i * len(scalars) + j] = v
            x = t.plus(
                x,
                t.matmul(
                    t.push(values^),
                    t.gather_params(self.params, weights),
                    len(scalars),
                ),
            )
        for f in range(len(fields)):
            ref field = fields[f]
            if field.privileged or field.kind != "cat" or len(field.rows) == 0:
                continue
            var rows = List[Int]()
            for i in range(count):
                var id = Int(round(raw[i * width + field.column]))
                rows.append(field.rows[min(max(0, id), len(field.rows) - 1)])
            x = t.plus(
                x,
                self.project(
                    t,
                    t.gather_params(self.params, rows),
                    field.projection,
                    self.cat_width,
                ),
            )
        return x

    def entity_rows(
        self, frame: Frame, mut t: Tape, mut starts: List[Int], mix: Bool = True
    ) raises -> Tuple[Int, Int]:
        """The entity tokens before the transformer. Returns the node of the embeddings before
        the reference fields mix them (the critic reads it) and the node of the transformer's
        input rows, the step token last. `starts` receives each entity type's first row.
        Without `mix` the reference fields are left out: the device engine applies them.
        """
        var d = self.d
        var n = len(self.entities)
        if len(frame.entities) != n:
            raise Error("Frame entity layout does not match model schema")
        var blocks = List[Int]()
        var total = 0
        for ty in range(n):
            ref e = frame.entities[ty]
            ref owner = self.entities[ty]
            starts.append(total)
            if len(e.fields) != len(e.ids) * owner.width:
                raise Error("Frame entity fields do not match model schema")
            var count = len(e.ids)
            total += count
            if count == 0:
                continue
            var tags = List[Int](length=count, fill=owner.tag)
            var names = List[Int](length=count, fill=-1)
            if len(owner.names) > 0:
                for i in range(count):
                    names[i] = owner.names[
                        min(max(0, e.ids[i]), len(owner.names) - 1)
                    ]
            blocks.append(
                self.embed(
                    t,
                    tags,
                    names,
                    owner.fields,
                    e.fields,
                    owner.width,
                    self.entity_name_proj,
                )
            )
        # Every entity token, before and after the reference fields exchange messages: each
        # public reference adds a projection of its target to its source and a reverse
        # projection of its source to its target, both from the unmixed embeddings.
        var initial = t.pack(blocks) if len(blocks) != 1 else blocks[0]
        var mixed = initial
        for ty in range(n):
            ref e = frame.entities[ty]
            ref owner = self.entities[ty]
            for f in range(len(owner.fields)):
                ref field = owner.fields[f]
                if field.kind != "ref" or field.privileged or not mix:
                    continue
                var sources = List[Int]()
                var targets = List[Int]()
                for i in range(len(e.ids)):
                    var id = Int(
                        round(e.fields[i * owner.width + field.column])
                    )
                    if id < 0 or id >= len(frame.entities[field.target].ids):
                        continue
                    sources.append(starts[ty] + i)
                    targets.append(starts[field.target] + id)
                if len(sources) == 0:
                    continue
                var forward = self.project(
                    t, t.gather_rows(initial, targets, d), field.projection, d
                )
                mixed = t.scatter_rows(mixed, forward, sources, d)
                var reverse = self.project(
                    t, t.gather_rows(initial, sources, d), field.reverse, d
                )
                mixed = t.scatter_rows(mixed, reverse, targets, d)
        var step = t.weight(self.params, self.step_token)
        var rows = t.pack([mixed, step]) if total > 0 else step
        return (initial, rows)

    def trunk(self, mut t: Tape, input: Int) -> Tuple[Int, Int]:
        """The transformer over the rows of node `input`: the final tokens and their mean.
        """
        var d = self.d
        var rows = input
        var rng = self.rng.copy()
        for layer in range(len(self.layers)):
            rows = self.encode_layer(t, rows, self.layers[layer], rng)
        rows = t.norm_rows(self.params, rows, self.norm.w, self.norm.b, d)
        var pooled = t.mean_rows(rows, d)
        return (rows, pooled)

    def check_actions(self, frame: Frame) raises:
        var count = len(frame.action_type)
        if (
            len(frame.action_id) != count
            or len(frame.action_slots) != count * self.slots
            or len(frame.action_fields) != count * self.action_width
        ):
            raise Error("Frame actions do not match model schema")

    def action_rows(self, frame: Frame, mut t: Tape) raises -> Int:
        """The embeddings of the frame's actions (at least one), before their slots.
        """
        var count = len(frame.action_type)
        var tags = List[Int]()
        var names = List[Int]()
        for i in range(count):
            var ty = frame.action_type[i]
            if ty < 0 or ty >= len(self.actions):
                raise Error("Invalid action type")
            ref owner = self.actions[ty]
            tags.append(owner.tag)
            names.append(
                owner.names[
                    min(max(0, frame.action_id[i]), len(owner.names) - 1)
                ] if len(owner.names)
                > 0 else -1
            )
        var actions = self.embed(
            t,
            tags,
            names,
            self.actions[0].fields,
            frame.action_fields,
            self.action_width,
            self.action_name_proj,
        )
        return actions

    def apply_slots(
        self,
        frame: Frame,
        mut t: Tape,
        rows: Int,
        input: Int,
        starts: List[Int],
    ) -> Int:
        """Node `input` (the action rows) plus, for each (action type, slot), the projection of
        the final token it refers to."""
        var d = self.d
        var count = len(frame.action_type)
        var actions = input
        # Slots: each (action type, slot) projects the final tokens it refers to.
        for ty in range(len(self.actions)):
            ref owner = self.actions[ty]
            for j in range(len(owner.slots)):
                ref slot = owner.slots[j]
                var chosen = List[Int]()
                var tokens = List[Int]()
                for i in range(count):
                    if frame.action_type[i] != ty:
                        continue
                    var id = frame.action_slots[i * self.slots + j]
                    if id < 0 or id >= len(frame.entities[slot.target].ids):
                        continue
                    chosen.append(i)
                    tokens.append(starts[slot.target] + id)
                if len(chosen) == 0:
                    continue
                var y = self.project(
                    t, t.gather_rows(rows, tokens, d), slot.projection, d
                )
                actions = t.scatter_rows(actions, y, chosen, d)
        return actions

    def policy_logits(self, mut t: Tape, actions: Int, pooled: Int) -> Int:
        var d = self.d
        var hidden = t.gelu(
            self.project(
                t,
                t.concat_rows(actions, pooled, d),
                self.policy.hidden,
                2 * d,
            )
        )
        var logits = self.project(
            t,
            hidden,
            self.policy.output,
            self.widths[self.policy.output.w],
        )
        return logits

    def critic(
        self,
        frame: Frame,
        mut t: Tape,
        initial: Int,
        rows: Int,
        pooled: Int,
        starts: List[Int],
    ) -> Int:
        """The value node."""
        var d = self.d
        var n = len(self.entities)
        # The privileged critic input: per entity, its privileged fields and references, gated
        # by its final token; averaged per type and summed over types.
        var priv = t.push(zeros(d))
        var ones = t.push(List[Float32](length=d, fill=1))
        for ty in range(n):
            ref owner = self.entities[ty]
            ref e = frame.entities[ty]
            if owner.private_bias < 0 or len(e.ids) == 0:
                continue
            var subtotal = t.push(zeros(d))
            for i in range(len(e.ids)):
                var p = t.weight(self.params, owner.private_bias)
                p = self.features(
                    t, p, e.fields, i * owner.width, owner.fields, True
                )
                for j in range(len(owner.fields)):
                    ref f = owner.fields[j]
                    if f.kind != "ref" or not f.privileged:
                        continue
                    var id = Int(round(e.fields[i * owner.width + f.column]))
                    if id >= 0 and id < len(frame.entities[f.target].ids):
                        p = t.plus(
                            p,
                            self.affine(
                                t,
                                t.slice(
                                    initial, (starts[f.target] + id) * d, d
                                ),
                                f.projection,
                            ),
                        )
                var token = t.slice(rows, (starts[ty] + i) * d, d)
                var gate = t.plus(ones, self.affine(t, token, self.gate))
                subtotal = t.plus(subtotal, t.times(p, gate))
            priv = t.plus(priv, t.scaled(subtotal, 1 / Float32(len(e.ids))))
        var v = self.head(
            t,
            t.concat(pooled, self.affine(t, priv, self.private_out)),
            self.value,
        )
        return v

    def run(self, frame: Frame, mut t: Tape) raises -> Tuple[Int, Int]:
        var starts = List[Int]()
        var stream = self.entity_rows(frame, t, starts)
        var encoded = self.trunk(t, stream[1])
        self.check_actions(frame)
        var logits: Int
        if len(frame.action_type) == 0:
            logits = t.push(Vec())
        else:
            var actions = self.action_rows(frame, t)
            actions = self.apply_slots(frame, t, encoded[0], actions, starts)
            logits = self.policy_logits(t, actions, encoded[1])
        var v = self.critic(frame, t, stream[0], encoded[0], encoded[1], starts)
        return (logits, v)

    def forward(
        mut self, frame: Frame, record: Bool, training: Bool = False
    ) raises -> Forward:
        """One frame's forward pass, on the CPU whatever the network's device: the device runs
        batches only (`forward_batch`)."""
        return self.forward_cpu(frame, record, training)

    def forward_cpu(
        self, frame: Frame, record: Bool, training: Bool = False
    ) raises -> Forward:
        """The forward pass on the CPU. It reads the parameters only, so several threads can
        run it at once while nothing updates the weights."""
        var tape = Tape(record, training)
        var ids = self.run(frame, tape)
        ref stats = self.params[self.value_norm].value
        return Forward(tape^, ids^, stats[0], stats[1])

    def predict(
        mut self, frame: Frame, training: Bool = False
    ) raises -> Tuple[List[Float32], Float32]:
        return self.forward(frame, False, training).outputs()

    def backward(
        mut self,
        frame: Frame,
        d_logits: List[Float32],
        d_value: Float32,
        training: Bool = False,
    ) raises:
        var forward = self.forward(frame, True, training)
        self.propagate(forward^, d_logits, d_value)
        if training and self.dropout > 0:
            _ = self.rng.uniform()

    def propagate(
        mut self,
        var forward: Forward,
        d_logits: List[Float32],
        d_value: Float32,
    ) raises:
        ref t = forward.tape
        ref ids = forward.ids
        if not t.training or len(d_logits) != len(t.nodes[ids[0]].value):
            raise Error("Gradient action count does not match frame")
        for i in range(len(d_logits)):
            t.nodes[ids[0]].grad[i] = d_logits[i]
        t.nodes[ids[1]].grad[0] = d_value * forward.value_scale
        t.backward(self.params, self.grads)

    def propagate_into(
        self,
        var forward: Forward,
        d_logits: List[Float32],
        d_value: Float32,
        mut grads: List[Vec],
    ) raises:
        """Backward pass of a `forward_cpu` result into `grads` (laid out like `self.grads`).
        It reads the parameters only, so threads can each fill their own `grads`.
        """
        ref t = forward.tape
        ref ids = forward.ids
        if not t.training or len(d_logits) != len(t.nodes[ids[0]].value):
            raise Error("Gradient action count does not match frame")
        for i in range(len(d_logits)):
            t.nodes[ids[0]].grad[i] = d_logits[i]
        t.nodes[ids[1]].grad[0] = d_value * forward.value_scale
        t.backward(self.params, grads)

    def plan(self) -> GpuPlan:
        """The parameters the batched device engine runs."""
        var layers = List[List[Int]]()
        for l in self.layers:
            layers.append(
                [
                    l.norm1.w,
                    l.norm1.b,
                    l.qkv.w,
                    l.qkv.b,
                    l.out_proj.w,
                    l.out_proj.b,
                    l.norm2.w,
                    l.norm2.b,
                    l.ff1.w,
                    l.ff1.b,
                    l.ff2.w,
                    l.ff2.b,
                ]
            )
        var slots = List[Int]()
        for owner in self.actions:
            for slot in owner.slots:
                slots.append(slot.projection.w)
        var links = List[Int]()
        for owner in self.entities:
            for field in owner.fields:
                if field.kind == "ref" and not field.privileged:
                    links.append(field.projection.w)
                    links.append(field.reverse.w)
        var sizes = List[Int]()
        for parameter in self.params:
            sizes.append(len(parameter.value))
        return GpuPlan(
            self.d,
            self.heads,
            len(self.params[self.policy.hidden.b].value),
            layers^,
            self.norm.w,
            self.norm.b,
            self.policy.hidden.w,
            self.policy.hidden.b,
            self.policy.output.w,
            self.policy.output.b,
            slots^,
            links^,
            sizes^,
        )

    def batch_end(self, frames: List[FramePointer], start: Int) -> Int:
        """The end of the largest run of `frames` from `start` that fits one device batch (at
        least one frame)."""
        var end = start
        if not self.gpu:
            return len(frames)
        ref engine = self.gpu.value()
        var tokens = 0
        var actions = 0
        var probs = 0
        while end < len(frames):
            ref frame = frames[end][]
            var n = 1
            for e in frame.entities:
                n += len(e.ids)
            tokens += n
            actions += len(frame.action_type)
            probs += engine.score_floats(n)
            if end > start and not engine.fits(
                end - start + 1,
                tokens,
                actions,
                probs,
                actions * self.slots + tokens * len(engine.plan.links),
            ):
                break
            end += 1
        return end

    def forward_batch(
        mut self, frames: List[FramePointer], record: Bool, threads: Int
    ) raises -> Staged:
        """The forward pass of many frames at once on the network's GPU: every frame's logits and
        value. The frames must fit one device batch (`batch_end`). With `record`, the result can
        go to `backward_batch`.

        Each frame's embeddings and value head run on the CPU, on up to `threads` threads; the
        transformer and the policy head run on the device for the whole batch.
        """
        if not self.gpu:
            raise Error("forward_batch needs a network on a GPU")
        comptime if has_accelerator():
            var engine = self.gpu.take()
            try:
                var staged = self.stage(engine, frames, record, threads)
                self.gpu = engine^
                return staged^
            except error:
                self.gpu = engine^
                raise error
        else:
            raise Error(CPU_ONLY)

    def stage(
        self,
        mut engine: GpuEngine,
        frames: List[FramePointer],
        record: Bool,
        threads: Int,
    ) raises -> Staged:
        var count = len(frames)
        var d = self.d
        var tick = now()
        if engine.dirty:
            for p in engine.owned():
                engine.stage_weight(p, self.params[p].value, self.transposed[p])
            engine.commit_weights()
        # The batch's shape: token and action rows per frame, and the rows each slot connects.
        var layout = GpuLayout(len(engine.plan.slots) + len(engine.plan.links))
        var token_at = 0
        var action_at = 0
        for i in range(count):
            ref frame = frames[i][]
            if len(frame.entities) != len(self.entities):
                raise Error("Frame entity layout does not match model schema")
            self.check_actions(frame)
            var starts = List[Int]()
            var total = 0
            for e in frame.entities:
                starts.append(total)
                total += len(e.ids)
            var actions = len(frame.action_type)
            var slot = 0
            for ty in range(len(self.actions)):
                ref owner = self.actions[ty]
                for j in range(len(owner.slots)):
                    var target = owner.slots[j].target
                    for a in range(actions):
                        if frame.action_type[a] != ty:
                            continue
                        var id = frame.action_slots[a * self.slots + j]
                        if id < 0 or id >= len(frame.entities[target].ids):
                            continue
                        layout.targets[slot].append(action_at + a)
                        layout.sources[slot].append(
                            token_at + starts[target] + id
                        )
                    slot += 1
            # Reference fields: the target's projection is added to the source, and the
            # source's reverse projection to the target (`entity_rows`).
            for ty in range(len(self.entities)):
                ref e = frame.entities[ty]
                ref owner = self.entities[ty]
                for field in owner.fields:
                    if field.kind != "ref" or field.privileged:
                        continue
                    if len(e.fields) != len(e.ids) * owner.width:
                        raise Error(
                            "Frame entity fields do not match model schema"
                        )
                    for k in range(len(e.ids)):
                        var id = Int(
                            round(e.fields[k * owner.width + field.column])
                        )
                        if id < 0 or id >= len(
                            frame.entities[field.target].ids
                        ):
                            continue
                        var source = token_at + starts[ty] + k
                        var target = token_at + starts[field.target] + id
                        layout.targets[slot].append(source)
                        layout.sources[slot].append(target)
                        layout.targets[slot + 1].append(target)
                        layout.sources[slot + 1].append(source)
                    slot += 2
            layout.tokens.append(total + 1)
            layout.actions.append(actions)
            token_at += total + 1
            action_at += actions
        engine.begin(layout)
        engine.seconds[0] += now() - tick
        tick = now()
        var staged = Staged(count)
        ref stats = self.params[self.value_norm].value
        staged.value_scale = stats[1]
        var shift = stats[0]
        var scale = stats[1]
        var errors = List[String](length=count, fill=String())
        var x0 = engine.host(H_X0)
        var act = engine.host(H_ACT)

        def embed(
            i: Int,
        ) {
            ref self,
            ref frames,
            ref engine,
            mut staged,
            mut errors,
            var x0,
            var act,
            var record,
            var d,
        }:
            try:
                ref frame = frames[i][]
                var tape = Tape(record)
                var starts = List[Int]()
                var stream = self.entity_rows(frame, tape, starts, False)
                var size = (engine.token_at[i + 1] - engine.token_at[i]) * d
                if len(tape.nodes[stream[1]].value) != size:
                    raise Error("Frame tokens do not match the batch layout")
                host_copy(
                    x0.unsafe_offset(engine.token_at[i] * d),
                    tape.nodes[stream[1]].value.unsafe_ptr(),
                    size,
                )
                var actions = -1
                if len(frame.action_type) > 0:
                    actions = self.action_rows(frame, tape)
                    host_copy(
                        act.unsafe_offset(engine.action_at[i] * d),
                        tape.nodes[actions].value.unsafe_ptr(),
                        len(tape.nodes[actions].value),
                    )
                staged.frames[i] = StagedFrame(
                    tape^, starts^, stream[0], stream[1], actions, 0, 0
                )
            except error:
                errors[i] = String(error)

        if threads > 1 and count > 1:
            parallelize(embed, count, min(count, threads))
        else:
            for i in range(count):
                embed(i)
        for error in errors:
            if error:
                raise Error(error)
        engine.seconds[1] += now() - tick
        tick = now()
        engine.forward()
        engine.seconds[2] += now() - tick
        tick = now()
        var rows = engine.host(H_ROWS)
        var pooled = engine.host(H_POOLED)
        var logits = engine.host(H_LOGITS)

        def finish(
            i: Int,
        ) {
            ref self,
            ref frames,
            ref engine,
            mut staged,
            var rows,
            var pooled,
            var logits,
            var d,
            var shift,
            var scale,
        }:
            ref frame = frames[i][]
            var size = (engine.token_at[i + 1] - engine.token_at[i]) * d
            var final = zeros(size)
            host_copy(
                final.unsafe_ptr(),
                rows.unsafe_offset(engine.token_at[i] * d),
                size,
            )
            var mean = zeros(d)
            host_copy(mean.unsafe_ptr(), pooled.unsafe_offset(i * d), d)
            var starts = staged.frames[i].starts.copy()
            var initial = staged.frames[i].initial
            var leaf = staged.frames[i].tape.push(final^)
            var summary = staged.frames[i].tape.push(mean^)
            var value = self.critic(
                frame, staged.frames[i].tape, initial, leaf, summary, starts
            )
            staged.frames[i].leaf = leaf
            staged.frames[i].value = value
            var actions = engine.action_at[i + 1] - engine.action_at[i]
            var out = zeros(actions)
            host_copy(
                out.unsafe_ptr(),
                logits.unsafe_offset(engine.action_at[i]),
                actions,
            )
            staged.logits[i] = out^
            staged.values[i] = (
                shift + scale * staged.frames[i].tape.nodes[value].value[0]
            )

        if threads > 1 and count > 1:
            parallelize(finish, count, min(count, threads))
        else:
            for i in range(count):
                finish(i)
        engine.seconds[3] += now() - tick
        return staged^

    def backward_batch(
        mut self,
        mut staged: Staged,
        d_logits: List[List[Float32]],
        d_values: List[Float32],
        mut grads: List[List[Vec]],
    ) raises:
        """The backward pass of a recorded `forward_batch`, given each frame's gradients of the
        loss with respect to its logits and its value.

        Frame i's gradients of the parameters the CPU runs are added to `grads[i % len(grads)]`
        (each laid out like `self.grads`), one thread per buffer. Those of the transformer and
        the policy head are added to the device's accumulators (`zero_device_grads`,
        `add_device_grads`)."""
        if not self.gpu:
            raise Error("backward_batch needs a network on a GPU")
        var count = len(staged.frames)
        if len(d_logits) != count or len(d_values) != count or len(grads) == 0:
            raise Error("Gradient count does not match the batch")
        for i in range(count):
            if len(d_logits[i]) != len(staged.logits[i]):
                raise Error("Gradient action count does not match frame")
        comptime if has_accelerator():
            var engine = self.gpu.take()
            try:
                self.unstage(engine, staged, d_logits, d_values, grads)
            except error:
                self.gpu = engine^
                raise error
            self.gpu = engine^
        else:
            raise Error(CPU_ONLY)

    def unstage(
        self,
        mut engine: GpuEngine,
        mut staged: Staged,
        d_logits: List[List[Float32]],
        d_values: List[Float32],
        mut grads: List[List[Vec]],
    ) raises:
        var count = len(staged.frames)
        var workers = min(len(grads), count)
        var d = self.d
        var scale = staged.value_scale
        var drows = engine.host(H_DROWS)
        var dpooled = engine.host(H_DPOOLED)
        var dlog = engine.host(H_DLOG)
        var tick = now()

        def head(
            w: Int,
        ) {
            ref self,
            ref engine,
            ref d_logits,
            ref d_values,
            mut staged,
            mut grads,
            var drows,
            var dpooled,
            var dlog,
            var workers,
            var count,
            var d,
            var scale,
        }:
            var i = w
            while i < count:
                var leaf = staged.frames[i].leaf
                var value = staged.frames[i].value
                ref t = staged.frames[i].tape
                t.nodes[value].grad[0] = d_values[i] * scale
                t.backward_range(self.params, grads[w], len(t.nodes) - 1, leaf)
                host_copy(
                    drows.unsafe_offset(engine.token_at[i] * d),
                    t.nodes[leaf].grad.unsafe_ptr(),
                    len(t.nodes[leaf].grad),
                )
                host_copy(
                    dpooled.unsafe_offset(i * d),
                    t.nodes[leaf + 1].grad.unsafe_ptr(),
                    d,
                )
                host_copy(
                    dlog.unsafe_offset(engine.action_at[i]),
                    d_logits[i].unsafe_ptr(),
                    len(d_logits[i]),
                )
                i += workers

        if workers > 1 and workers > 1:
            parallelize(head, workers, min(workers, workers))
        else:
            for i in range(workers):
                head(i)
        engine.seconds[4] += now() - tick
        tick = now()
        engine.backward()
        engine.seconds[5] += now() - tick
        tick = now()
        var dx0 = engine.host(H_X0)
        var dact = engine.host(H_ACT)

        def tail(
            w: Int,
        ) {
            ref self,
            ref engine,
            mut staged,
            mut grads,
            var dx0,
            var dact,
            var workers,
            var count,
            var d,
        }:
            var i = w
            while i < count:
                var leaf = staged.frames[i].leaf
                var input = staged.frames[i].input
                var actions = staged.frames[i].actions
                ref t = staged.frames[i].tape
                add_into(
                    t.nodes[input].grad.unsafe_ptr(),
                    dx0.unsafe_offset(engine.token_at[i] * d),
                    len(t.nodes[input].grad),
                )
                if actions >= 0:
                    add_into(
                        t.nodes[actions].grad.unsafe_ptr(),
                        dact.unsafe_offset(engine.action_at[i] * d),
                        len(t.nodes[actions].grad),
                    )
                t.backward_range(self.params, grads[w], leaf - 1, 0)
                i += workers

        if workers > 1 and workers > 1:
            parallelize(tail, workers, min(workers, workers))
        else:
            for i in range(workers):
                tail(i)
        engine.seconds[6] += now() - tick

    def zero_device_grads(self) raises:
        comptime if has_accelerator():
            if self.gpu:
                self.gpu.value().zero_grads()

    def add_device_grads(mut self) raises:
        """Add the gradients the device accumulated since `zero_device_grads` to `self.grads`.
        """
        if not self.gpu:
            return
        comptime if has_accelerator():
            var engine = self.gpu.take()
            try:
                engine.add_grads(self.grads)
            except error:
                self.gpu = engine^
                raise error
            self.gpu = engine^

    def zero_grad(mut self):
        for i in range(len(self.grads)):
            for j in range(len(self.grads[i])):
                self.grads[i][j] = 0

    def update(mut self, lr: Float64, max_grad_norm: Float64) raises -> Float64:
        var sum: Float64 = 0
        for i in range(len(self.grads)):
            for j in range(len(self.grads[i])):
                var g = Float64(self.grads[i][j])
                sum += g * g
        var norm = sqrt(sum)
        if not isfinite(norm):
            self.zero_grad()
            return -1
        var scale = Float32(
            max_grad_norm / norm if max_grad_norm > 0
            and norm > max_grad_norm else 1
        )
        self.step_count += 1
        var c1 = Float32(1 - exp(Float64(self.step_count) * log(Float64(0.9))))
        var c2 = Float32(
            1 - exp(Float64(self.step_count) * log(Float64(0.999)))
        )
        for i in range(len(self.params)):
            ref p = self.params[i]
            ref grad = self.grads[i]
            for j in range(len(p.value)):
                var g = scale * grad[j]
                p.first[j] = 0.9 * p.first[j] + 0.1 * g
                p.second[j] = 0.999 * p.second[j] + 0.001 * g * g
                p.value[j] -= (
                    Float32(lr)
                    * (p.first[j] / c1)
                    / (sqrt(p.second[j] / c2) + 0.00001)
                )
                grad[j] = 0
        self.refresh()
        return norm

    def reset_optimizer(mut self):
        self.step_count = 0
        self.zero_grad()
        for i in range(len(self.params)):
            var n = len(self.params[i].value)
            self.params[i].first = zeros(n)
            self.params[i].second = zeros(n)

    def update_ema(mut self, decay: Float64):
        var d = Float32(decay)
        for i in range(len(self.params)):
            for j in range(len(self.params[i].value)):
                self.ema[i][j] = (
                    d * self.ema[i][j] + (1 - d) * self.params[i].value[j]
                )

    def save(mut self, path: String, metadata: Json) raises:
        var temp = temp_checkpoint(path)
        try:
            var stream = Stream(temp, "wb")
            stream.put_text("AlphaArena Mojo 1")
            stream.put_text(self.shape)
            stream.put_text(self.signatures.dump())
            stream.put_text(metadata.dump())
            stream.put_int(self.step_count)
            stream.put_int(Int(self.rng.state))
            stream.put_int(len(self.params))
            for i in range(len(self.params)):
                ref p = self.params[i]
                stream.put_text(p.name)
                stream.put_int(len(p.value))
                stream.put_vec(p.value)
                stream.put_vec(self.ema[i])
                stream.put_vec(p.first)
                stream.put_vec(p.second)
            stream.close()
            replace_checkpoint(temp, path)
        except error:
            remove_temp(temp)
            raise error

    def load(mut self, path: String, use_ema: Bool) raises -> Json:
        var stream = Stream(path, "rb")
        if stream.get_text() != "AlphaArena Mojo 1":
            raise Error("Unsupported checkpoint format")
        if stream.get_text() != self.shape:
            raise Error("Checkpoint model dimensions do not match")
        var previous = Json.parse(stream.get_text())
        for key in self.signatures.keys():
            if (
                previous.has(key)
                and previous[key].dump() != self.signatures[key].dump()
            ):
                raise Error("Incompatible checkpoint input " + key)
        var metadata = Json.parse(stream.get_text())
        var step = stream.get_int()
        var rng = UInt64(stream.get_int())
        var count = stream.get_int()
        if step < 0 or count < 0 or count > 10000000:
            raise Error("Invalid checkpoint header")
        var indices = Dict[String, Int]()
        for i in range(len(self.params)):
            indices[self.params[i].name] = i
        var present = List[Bool](length=len(self.params), fill=False)
        var loaded = self.params.copy()
        var ema = self.ema.copy()
        for _ in range(count):
            var name = stream.get_text()
            var size = stream.get_int()
            if size < 1 or size > 16000000:
                raise Error("Invalid checkpoint parameter size")
            var idx = indices.get(name, -1)
            if idx >= 0 and (len(loaded[idx].value) != size or present[idx]):
                raise Error("Invalid or repeated checkpoint parameter " + name)
            var value = stream.get_vec(size)
            var shadow = stream.get_vec(size)
            var first = stream.get_vec(size)
            var second = stream.get_vec(size)
            if idx >= 0:
                present[idx] = True
                loaded[idx].value = shadow.copy() if use_ema else value^
                loaded[idx].first = first^
                loaded[idx].second = second^
                ema[idx] = shadow^
        stream.finish_read()
        for i in range(len(loaded)):
            if present[i]:
                continue
            var name = loaded[i].name.copy()
            if (
                name.startswith("layer.")
                or name.startswith("norm.")
                or name.startswith("value.")
                or name.startswith("policy.")
                or name == "step_token"
                or name.startswith("priv_gate.")
                or name.startswith("priv_out.")
                or name.startswith("entity_name_proj.")
                or name.startswith("action_name_proj.")
            ):
                raise Error(
                    "Checkpoint is missing structural parameter " + name
                )
            var categorical_row = name.startswith("field:") and "=" in name
            var initialize_zero = True
            if categorical_row:
                var key = String(name.split("=")[0])
                initialize_zero = previous.has(key)
            if initialize_zero:
                loaded[i].value = zeros(len(loaded[i].value))
            if name == "value_norm":
                loaded[i].value[1] = 1
            loaded[i].first = zeros(len(loaded[i].value))
            loaded[i].second = zeros(len(loaded[i].value))
            ema[i] = loaded[i].value.copy()
        self.params = loaded^
        self.zero_grad()
        self.refresh()
        self.ema = ema^
        self.step_count = step
        self.rng.state = rng
        return metadata^


comptime SHAPE_KEYS = [
    "d_model",
    "n_heads",
    "n_layers",
    "ff_mult",
    "head_hidden",
    "name_dim",
    "cat_dim",
]
"""The model settings a checkpoint's parameters depend on."""


def checkpoint_shape(path: String, cfg: Json) raises -> Json:
    """`cfg` with the model shape (SHAPE_KEYS) of the config saved in checkpoint `path`, so a
    network can be built to load it without repeating the `--set model.*` overrides it was
    trained with. Inputs (fields, hints, privileged critic) still come from `cfg`.
    """
    var out = cfg.copy()
    var stream = Stream(path, "rb")
    if stream.get_text() != "AlphaArena Mojo 1":
        return out^
    _ = stream.get_text()
    _ = stream.get_text()
    var metadata = Json.parse(stream.get_text())
    if metadata.kind() != "object":
        return out^
    var saved = metadata["config"]["model"]
    if saved.kind() != "object":
        return out^
    var model = out["model"].copy()
    for key in materialize[SHAPE_KEYS]():
        if saved.has(key):
            model.set(key, saved[key])
    out.set("model", model)
    return out^


def _rescale_output(
    mut weight: Vec, mut bias: Vec, mut stats: Vec, mean: Float64, std: Float64
):
    """Rescale a value output layer from the normalization in `stats` (mean, std, updates) to
    (`mean`, `std`), keeping mean + std * (weight . h + bias) unchanged for every h.
    """
    var old_mean = Float64(stats[0])
    var old_std = Float64(stats[1])
    for i in range(len(weight)):
        weight[i] = Float32(Float64(weight[i]) * old_std / std)
    bias[0] = Float32((old_std * Float64(bias[0]) + old_mean - mean) / std)
    stats[0] = Float32(mean)
    stats[1] = Float32(std)
    stats[2] += 1


comptime CPU_ONLY = (
    "CPU-only build. Rebuild with a supported GPU visible or use cpu."
)


def device_index(requested: String) raises -> Int:
    """-1 for the CPU, otherwise the index of the GPU `requested` names (0 is the default GPU).
    """
    if requested == "cpu" or requested == "auto" or requested == "":
        return -1
    if requested == "gpu" or requested == "cuda" or requested == "rocm":
        return 0
    if (
        requested.startswith("cuda:")
        or requested.startswith("gpu:")
        or requested.startswith("rocm:")
    ):
        var parts = requested.split(":")
        var index = Int(parts[1])
        if index >= 0:
            return index
    raise Error("Unknown model device " + requested)


def check_device(requested: String) raises:
    _ = device_index(requested)


def prediction_device(requested: String) raises -> String:
    """The device for a network that only predicts one frame at a time (evaluation, planners,
    teachers, cloning): always the CPU, since only batched training runs on a GPU. Asking for a
    GPU says so on stderr instead of opening a device that would go unused."""
    if device_index(requested) >= 0:
        print(
            "note: device",
            requested,
            "is not used here; single-frame predictions run on the CPU",
            file=stderr,
        )
    return "cpu"


def open_device(requested: String, plan: GpuPlan) raises -> Optional[GpuEngine]:
    var index = device_index(requested)
    if index < 0:
        return None
    comptime if has_accelerator():
        limit_device_memory(DEFAULT_MEMORY_MB, False)
        return GpuEngine(DeviceContext(index), plan)
    else:
        raise Error(CPU_ONLY)


struct Parity(Copyable, Movable):
    """How closely a network on a device agrees with the same network on the CPU.
    """

    var output_error: Float64
    var gradient_error: Float64
    var repeatable: Bool
    """Two device runs of the same batch gave the same bits."""
    var frames_per_second: Float64

    def __init__(out self):
        self.output_error = 0
        self.gradient_error = 0
        self.repeatable = True
        self.frames_per_second = 0


def parity(
    mut cpu: Net, mut other: Net, frames: List[Frame], threads: Int
) raises -> Parity:
    """Compare `other` (on a device) with `cpu`, which has the same weights: every logit and
    value of `frames`, and every parameter's gradient of a fixed loss. Both keep the gradient
    in `grads`."""
    var result = Parity()
    var pointers = List[FramePointer]()
    for i in range(len(frames)):
        pointers.append(frame_pointer(frames[i]))
    var d_logits = List[List[Float32]]()
    var d_values = List[Float32]()
    cpu.zero_grad()
    for i in range(len(frames)):
        var count = len(frames[i].action_type)
        var g = List[Float32]()
        for a in range(count):
            g.append(Float32(2 * ((a + i) % 2) - 1) / Float32(count + i))
        var d_value = Float32(0.125) * Float32(1 + i % 3)
        var forward = cpu.forward_cpu(frames[i], True)
        cpu.propagate(forward^, g, d_value)
        d_logits.append(g^)
        d_values.append(d_value)
    var first = List[Vec]()
    for attempt in range(2):
        other.zero_grad()
        other.zero_device_grads()
        var buffers = List[List[Vec]]()
        for _ in range(max(1, threads)):
            var g = List[Vec]()
            for i in range(len(other.grads)):
                g.append(zeros(len(other.grads[i])))
            buffers.append(g^)
        var start = 0
        var started = now()
        while start < len(frames):
            var end = other.batch_end(pointers, start)
            var part = List[FramePointer]()
            var part_logits = List[List[Float32]]()
            var part_values = List[Float32]()
            for i in range(start, end):
                part.append(pointers[i])
                part_logits.append(d_logits[i].copy())
                part_values.append(d_values[i])
            var staged = other.forward_batch(part, True, threads)
            if attempt == 0:
                for i in range(start, end):
                    var want = cpu.predict(frames[i])
                    var logits = want[0].copy()
                    result.output_error = max(
                        result.output_error,
                        Float64(abs(want[1] - staged.values[i - start])),
                    )
                    if len(logits) != len(staged.logits[i - start]):
                        raise Error(
                            "device logits do not match the frame's actions"
                        )
                    for a in range(len(logits)):
                        result.output_error = max(
                            result.output_error,
                            Float64(
                                abs(logits[a] - staged.logits[i - start][a])
                            ),
                        )
            other.backward_batch(staged, part_logits, part_values, buffers)
            start = end
        for w in range(len(buffers)):
            for i in range(len(other.grads)):
                for j in range(len(other.grads[i])):
                    other.grads[i][j] += buffers[w][i][j]
        other.add_device_grads()
        result.frames_per_second = Float64(len(frames)) / max(
            now() - started, 0.000001
        )
        if attempt == 0:
            for i in range(len(other.grads)):
                first.append(other.grads[i].copy())
        else:
            for i in range(len(other.grads)):
                for j in range(len(other.grads[i])):
                    if other.grads[i][j] != first[i][j]:
                        result.repeatable = False
    for i in range(len(cpu.grads)):
        # Relative to the parameter's largest gradient (at least 1): sums over many frames
        # differ in proportion to their size.
        var largest: Float32 = 1
        var worst: Float32 = 0
        for j in range(len(cpu.grads[i])):
            var ga = cpu.grads[i][j]
            var gb = other.grads[i][j]
            if not isfinite(ga) or not isfinite(gb):
                raise Error("Nonfinite gradient in CPU/GPU check")
            largest = max(largest, abs(ga))
            worst = max(worst, abs(ga - gb))
        result.gradient_error = max(
            result.gradient_error, Float64(worst / largest)
        )
    if not isfinite(result.output_error):
        raise Error("Nonfinite output in CPU/GPU check")
    return result^


def parity_frames(counts: List[Int]) -> List[Frame]:
    """Frames for `PARITY_SCHEMA`, one per entry of `counts` (its number of units; it has as
    many actions, or none when the count is a multiple of 7)."""
    var frames = List[Frame]()
    for count in counts:
        var frame = Frame()
        var units = Entities()
        var marks = Entities()
        for i in range(count):
            units.ids.append(i % 2)
            units.fields.append(Float32(i + 1) * 0.5)
            units.fields.append(Float32(i % 2))
            units.fields.append(Float32((i * 3) % (count + 1) - 1))
            units.fields.append(Float32(i % 2))
            units.fields.append(Float32((i + 2) % count))
        for i in range(count % 3):
            marks.ids.append(0)
            marks.fields.append(Float32(i) - 0.5)
        frame.entities.append(units^)
        frame.entities.append(marks^)
        if count % 7 != 0:
            for i in range(count):
                frame.action_type.append(i % 3)
                frame.action_id.append(i % 2)
                frame.action_slots.append((i * 5) % count if i % 4 != 3 else -1)
                frame.action_slots.append(i % 2 if i % 3 == 2 else -1)
                frame.action_fields.append(Float32(i) * 0.25)
        frames.append(frame^)
    return frames^


comptime PARITY_SCHEMA = '{"game":"parity","name_lists":{"unit":["one","two"]},"entity_types":[{"name":"unit","names":"unit","fields":[{"name":"hp","kind":"float"},{"name":"color","kind":"cat","size":2},{"name":"friend","kind":"ref","target":"unit"},{"name":"hidden","kind":"bool","privileged":true},{"name":"ally","kind":"ref","target":"unit","privileged":true}]},{"name":"mark","fields":[{"name":"level","kind":"float"}]}],"action_types":[{"name":"go","names":"unit","slots":[{"name":"target","target":"unit"}]},{"name":"stop"},{"name":"swap","slots":[{"name":"first","target":"unit"},{"name":"second","target":"unit"}]}],"action_fields":[{"name":"cost","kind":"float"}]}'
"""A schema that uses every kind of input: names, scalar, categorical, reference and
privileged fields, two entity types and actions with zero, one and two slots."""


def check_gpu(args: Args) raises -> Int:
    var requested = args.get("--device", "auto")
    var report = Json.obj()
    report.set("requested", Json(requested))
    var ok = False
    try:
        var device = "gpu" if requested == "auto" else requested
        var schema = Json.parse(PARITY_SCHEMA)
        var quick = args.has("--quick")
        var cfg = Json.parse(
            '{"model":{"d_model":16,"n_heads":4,"n_layers":1,"head_hidden":16,"cat_dim":4}}' if quick else '{"model":{"d_model":96,"n_heads":4,"n_layers":3,"head_hidden":192,"cat_dim":8}}'
        )
        var cpu = Net(schema, cfg, "cpu")
        var other = Net(schema, cfg, device)
        var counts: List[Int] = [4, 1, 7, 12, 2, 33]
        if not quick:
            for i in range(600):
                counts.append(1 + (i * 7) % 45)
        var frames = parity_frames(counts)
        var result = parity(cpu, other, frames, 4)
        ok = (
            Bool(other.gpu)
            and result.output_error < 0.0001
            and result.gradient_error < 0.0001
            and result.repeatable
        )
        report.set("device", Json(device))
        comptime if has_accelerator():
            report.set("device_name", Json(other.gpu.value().ctx.name()))
        report.set("gpu_available", Json(Bool(other.gpu)))
        report.set("frames", Json(len(frames)))
        report.set("max_output_error", Json(result.output_error))
        report.set("max_gradient_error", Json(result.gradient_error))
        report.set("repeatable", Json(result.repeatable))
        if not quick:
            report.set(
                "train_frames_per_second", Json(result.frames_per_second)
            )
    except error:
        report.set("gpu_available", Json(False))
        report.set("error", Json(String(error)))
    report.set("ok", Json(ok))
    print(report.dump())
    var path = args.get("--json")
    if path and path != "-":
        write_text(path, report.dump())
    return 0 if ok else 1
