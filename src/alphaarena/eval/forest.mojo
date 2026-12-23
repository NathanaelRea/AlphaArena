"""Hard-voting trees for public tabular observations with unique action ids.

Input columns are the single entity's numeric fields, the legal-id mask, then
the action fields by id (zeros for absent actions). Only legal ids can win.
"""
from alphaarena.data import Frame, Json, read_text
from alphaarena.schema import schema_hash


@fieldwise_init
struct Node(Copyable, Movable):
    var column: Int
    var threshold: Float64
    var left: Int
    var right: Int
    var label: Int


struct Forest(Movable):
    var roots: List[Int]
    var nodes: List[Node]
    var size: Int
    var count: Int
    var width: Int

    def __init__(out self, path: String, schema: Json) raises:
        var model = Json.parse(read_text(path))
        if model["format"].s() != "aa-tabular-1" or model[
            "schema_hash"
        ].s() != schema_hash(schema):
            raise Error("forest format or simulator schema mismatch")
        var types = schema["entity_types"]
        if len(types) != 1 or types[0]["capacity"].i() != 1:
            raise Error("forest needs a single public entity")
        var fields = types[0]["fields"]
        self.size = len(fields)
        for i in range(self.size):
            if fields[i]["privileged"].b():
                raise Error("forest cannot read privileged fields")
        self.count = schema["max_actions"].i()
        self.width = len(schema["action_fields"])
        var cols = self.size + self.count * (1 + self.width)
        self.roots = []
        self.nodes = []
        var trees = model["trees"]
        for i in range(len(trees)):
            var tree = trees[i]
            var offset = len(self.nodes)
            if not len(tree):
                raise Error("empty tree")
            self.roots.append(offset)
            for j in range(len(tree)):
                var row = tree[j]
                var col = row[0].i(-2)
                var left = row[2].i(-1)
                var right = row[3].i(-1)
                var label = row[4].i(-1)
                if (
                    len(row) != 5
                    or col < -1
                    or col >= cols
                    or label < 0
                    or label >= self.count
                ):
                    raise Error("invalid tree node")
                if col >= 0 and (
                    min(left, right) <= j or max(left, right) >= len(tree)
                ):
                    raise Error("invalid or cyclic tree")
                self.nodes.append(
                    Node(col, row[1].f(), offset + left, offset + right, label)
                )
        if not len(self.roots):
            raise Error("empty forest")

    def policy(self, frame: Frame) raises -> List[Float64]:
        if len(frame.entities[0].fields) != self.size:
            raise Error("missing forest input")
        var features = List[Float32](
            length=self.size + self.count * (1 + self.width), fill=0
        )
        ref src = frame.entities[0].fields
        for i in range(self.size):
            features[i] = src[i]
        for i in range(len(frame.action_id)):
            var code = frame.action_id[i]
            if (
                code < 0
                or code >= self.count
                or features[self.size + code] != 0
            ):
                raise Error("forest needs unique action ids below max_actions")
            features[self.size + code] = 1
            for k in range(self.width):
                features[
                    self.size + self.count + code * self.width + k
                ] = frame.action_fields[i * self.width + k]
        var votes = List[Int](length=self.count, fill=0)
        for root in self.roots:
            var index = Int(root)
            while self.nodes[index].column >= 0:
                ref node = self.nodes[index]
                index = (
                    node.left if Float64(features[node.column])
                    <= node.threshold else node.right
                )
            votes[self.nodes[index].label] += 1
        var mass = Float64(0)
        var policy = List[Float64](capacity=len(frame.action_id))
        for code in frame.action_id:
            var count = Float64(votes[code])
            policy.append(count)
            mass += count
        if mass == 0:
            # All trees predicted unavailable actions. Fall back to the
            # first legal control, consistently in evaluation and collection.
            policy[0] = 1
        else:
            for i in range(len(policy)):
                policy[i] /= mass
        return policy^
