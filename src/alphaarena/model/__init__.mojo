# Adapted from AlphaDefect (https://github.com/hmty-CHEN/AlphaDefect-Public, MIT, (c) 2026 Qiyue Chen), python/sts2rl/model.py at 51b6ccb.
from std.sys import has_accelerator
from std.math import sqrt, log, exp, isfinite, round
from alphaarena.data import Json, Frame, Entities, Rng, Args, now, write_text
from .gpu import DeviceContext, GpuWorkspace
from .checkpoint import Stream, temp_checkpoint, replace_checkpoint, remove_temp
from .tape import Tape, Vec, Parameter, zeros, transpose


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
    var gpu: Optional[GpuWorkspace]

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
        self.gpu = open_device(
            cfg.path("train.device").s("auto") if device == "" else device
        )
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
                    self.params[i].value, len(self.params[i].value) // cols, cols
                )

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
        """`keep_private = False` (model.privileged_critic = false) drops privileged fields."""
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

    def project(
        self,
        mut t: Tape,
        mut gpu: Optional[GpuWorkspace],
        x: Int,
        p: Projection,
        cols: Int,
    ) raises -> Int:
        """The linear layer `p` applied to every `cols`-wide row of node `x`."""
        return t.linear_rows(
            gpu, self.params, x, p.w, p.b, cols, self.transposed[p.w]
        )

    def encode_layer(
        self,
        mut t: Tape,
        x: Int,
        layer: Layer,
        mut rng: Rng,
        mut gpu: Optional[GpuWorkspace],
    ) raises -> Int:
        """One pre-norm transformer layer over `x`, a node holding every token as a row."""
        var d = self.d
        var h = t.norm_rows(self.params, x, layer.norm1.w, layer.norm1.b, d)
        var qkv = self.project(t, gpu, h, layer.qkv, d)
        var context = t.attention_rows(qkv, d, self.heads)
        var message = self.project(t, gpu, context, layer.out_proj, d)
        var residual = t.plus(x, self.drop(t, message, rng))
        var normalized = t.norm_rows(
            self.params, residual, layer.norm2.w, layer.norm2.b, d
        )
        var hidden = self.drop(
            t, t.gelu(self.project(t, gpu, normalized, layer.ff1, d)), rng
        )
        var output = self.project(
            t, gpu, hidden, layer.ff2, self.widths[layer.ff2.w]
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
        var cpu = Optional[GpuWorkspace](None)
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
                y = self.project(t, cpu, y, name_proj, self.name_width)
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
                    cpu,
                    t.gather_params(self.params, rows),
                    field.projection,
                    self.cat_width,
                ),
            )
        return x

    def run(
        self, frame: Frame, mut t: Tape, mut gpu: Optional[GpuWorkspace]
    ) raises -> Tuple[Int, Int]:
        var d = self.d
        var cpu = Optional[GpuWorkspace](None)
        var starts = List[Int]()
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
                if field.kind != "ref" or field.privileged:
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
                    t, cpu, t.gather_rows(initial, targets, d), field.projection, d
                )
                mixed = t.scatter_rows(mixed, forward, sources, d)
                var reverse = self.project(
                    t, cpu, t.gather_rows(initial, sources, d), field.reverse, d
                )
                mixed = t.scatter_rows(mixed, reverse, targets, d)
        var step = t.weight(self.params, self.step_token)
        var rows = t.pack([mixed, step]) if total > 0 else step
        var rng = self.rng.copy()
        for layer in range(len(self.layers)):
            rows = self.encode_layer(t, rows, self.layers[layer], rng, gpu)
        rows = t.norm_rows(self.params, rows, self.norm.w, self.norm.b, d)
        var pooled = t.mean_rows(rows, d)
        var count = len(frame.action_type)
        if (
            len(frame.action_id) != count
            or len(frame.action_slots) != count * self.slots
            or len(frame.action_fields) != count * self.action_width
        ):
            raise Error("Frame actions do not match model schema")
        var logits: Int
        if count == 0:
            logits = t.push(Vec())
        else:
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
                    ] if len(owner.names) > 0 else -1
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
                        t, cpu, t.gather_rows(rows, tokens, d), slot.projection, d
                    )
                    actions = t.scatter_rows(actions, y, chosen, d)
            var hidden = t.gelu(
                self.project(
                    t,
                    gpu,
                    t.concat_rows(actions, pooled, d),
                    self.policy.hidden,
                    2 * d,
                )
            )
            logits = self.project(
                t,
                gpu,
                hidden,
                self.policy.output,
                self.widths[self.policy.output.w],
            )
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
        return (logits, v)

    def forward(
        mut self, frame: Frame, record: Bool, training: Bool = False
    ) raises -> Forward:
        if not self.gpu:
            return self.forward_cpu(frame, record, training)
        var tape = Tape(record, training)
        var gpu = Optional[GpuWorkspace](self.gpu.take())
        var ids: Tuple[Int, Int]
        try:
            ids = self.run(frame, tape, gpu)
        except error:
            self.gpu = gpu^
            raise error
        self.gpu = gpu^
        ref stats = self.params[self.value_norm].value
        return Forward(tape^, ids^, stats[0], stats[1])

    def forward_cpu(
        self, frame: Frame, record: Bool, training: Bool = False
    ) raises -> Forward:
        """The forward pass on the CPU. It reads the parameters only, so several threads can
        run it at once while nothing updates the weights."""
        var tape = Tape(record, training)
        var none = Optional[GpuWorkspace](None)
        var ids = self.run(frame, tape, none)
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
        t.backward(self.params, self.grads, self.gpu)

    def propagate_into(
        self,
        var forward: Forward,
        d_logits: List[Float32],
        d_value: Float32,
        mut grads: List[Vec],
    ) raises:
        """Backward pass of a `forward_cpu` result into `grads` (laid out like `self.grads`).
        It reads the parameters only, so threads can each fill their own `grads`."""
        ref t = forward.tape
        ref ids = forward.ids
        if not t.training or len(d_logits) != len(t.nodes[ids[0]].value):
            raise Error("Gradient action count does not match frame")
        for i in range(len(d_logits)):
            t.nodes[ids[0]].grad[i] = d_logits[i]
        t.nodes[ids[1]].grad[0] = d_value * forward.value_scale
        var none = Optional[GpuWorkspace](None)
        t.backward(self.params, grads, none)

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
    trained with. Inputs (fields, hints, privileged critic) still come from `cfg`."""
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
    (`mean`, `std`), keeping mean + std * (weight . h + bias) unchanged for every h."""
    var old_mean = Float64(stats[0])
    var old_std = Float64(stats[1])
    for i in range(len(weight)):
        weight[i] = Float32(Float64(weight[i]) * old_std / std)
    bias[0] = Float32((old_std * Float64(bias[0]) + old_mean - mean) / std)
    stats[0] = Float32(mean)
    stats[1] = Float32(std)
    stats[2] += 1


def open_device(requested: String) raises -> Optional[GpuWorkspace]:
    if requested == "cpu" or requested == "auto":
        return None
    var index = -1
    if requested in ("gpu", "cuda", "rocm"):
        index = 0
    elif (
        requested.startswith("cuda:")
        or requested.startswith("gpu:")
        or requested.startswith("rocm:")
    ):
        var parts = requested.split(":")
        index = Int(parts[1])
    if index >= 0:
        comptime if has_accelerator():
            return GpuWorkspace(DeviceContext(index))
        else:
            raise Error("CPU-only build. Rebuild with a supported GPU visible or use cpu.")
    raise Error("Unknown model device " + requested)


def check_gpu(args: Args) raises -> Int:
    var requested = args.get("--device", "auto")
    var report = Json.obj()
    report.set("requested", Json(requested))
    var ok = False
    try:
        var device = "gpu" if requested == "auto" else requested
        var schema = Json.parse(
            '{"entity_types":[{"name":"piece","fields":[{"name":"hp","kind":"float"},{"name":"secret","kind":"float","privileged":true}]}],"action_types":[{"name":"go","slots":[{"name":"piece","target":"piece"}]},{"name":"stay"}]}'
        )
        var cfg = Json.parse(
            '{"model":{"d_model":16,"n_heads":4,"n_layers":1,"head_hidden":16}}'
        )
        var cpu = Net(schema, cfg, "cpu")
        var other = Net(schema, cfg, device)
        var frame = Frame()
        frame.action_type = [0, 1]
        frame.action_id = [0, 0]
        frame.action_slots = [1, -1]
        var pieces = Entities()
        pieces.ids = [0, 1, 2, 3]
        pieces.fields = [Float32(1), 2, 3, 4, 5, 6, 7, 8]
        frame.entities.append(pieces^)
        var a = cpu.predict(frame)
        var b = other.predict(frame)
        var cpu_logits = a[0].copy()
        var gpu_logits = b[0].copy()
        var error = abs(a[1] - b[1])
        for i in range(len(cpu_logits)):
            error = max(error, abs(cpu_logits[i] - gpu_logits[i]))
        cpu.backward(frame, [Float32(1), -1], 0.5)
        other.backward(frame, [Float32(1), -1], 0.5)
        var gradient_error: Float32 = 0
        for i in range(len(cpu.grads)):
            for j in range(len(cpu.grads[i])):
                var ga = cpu.grads[i][j]
                var gb = other.grads[i][j]
                if not isfinite(ga) or not isfinite(gb):
                    raise Error("Nonfinite gradient in CPU/GPU check")
                gradient_error = max(gradient_error, abs(ga - gb))
        ok = (
            Bool(other.gpu)
            and isfinite(error)
            and error < 0.0001
            and gradient_error < 0.0001
        )
        report.set("device", Json(device))
        report.set("gpu_available", Json(Bool(other.gpu)))
        report.set("max_output_error", Json(Float64(error)))
        report.set("max_gradient_error", Json(Float64(gradient_error)))
        if not args.has("--quick"):
            var iterations = 16
            var started = now()
            for _ in range(iterations):
                _ = other.predict(frame)
            var elapsed = now() - started
            report.set(
                "forward_frames_per_second",
                Json(Float64(iterations) / max(elapsed, 0.000001)),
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
