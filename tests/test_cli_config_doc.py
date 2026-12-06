"""docs/config.md stays accurate: its examples load, and every key in config.py is documented."""
import dataclasses
import re
import tomllib
from pathlib import Path

from alphaarena import config

ROOT = Path(__file__).resolve().parents[1]
DOC = (ROOT / "docs" / "config.md").read_text()


def toml_blocks() -> list[str]:
    return re.findall(r"```toml\n(.*?)```", DOC, re.S)


def test_doc_examples_load():
    blocks = toml_blocks()
    assert len(blocks) >= 3
    for b in blocks:
        cfg = config.from_dict(tomllib.loads(b))
        assert cfg.simulator.kind in ("pyo3", "capi", "socket", "pipe")
    full = config.from_dict(tomllib.loads(max(blocks, key=len)))
    assert full.model.fields["player.hp"].scale == 80 and full.reward.shaping[1].scalar == "floors"
    assert full.sweep.space["train.lr"] == {"log_uniform": [1e-4, 1e-3]}


def _sections(cls, prefix: str):
    for f in dataclasses.fields(cls):
        sub = config._TYPES.get(f.type if isinstance(f.type, str) else getattr(f.type, "__name__", ""))
        yield prefix, f.name
        if sub is not None:
            yield from _sections(sub, f"{prefix}.{f.name}" if prefix else f.name)
    if cls is config.RewardConfig:
        yield from _sections(config.ShapingTerm, "reward.shaping")
    if cls is config.ModelConfig:
        yield from _sections(config.FieldOverride, "model.fields")


def test_every_config_key_is_documented():
    missing = []
    for section, key in _sections(config.Config, ""):
        if key == "path" or not section:
            continue
        if not re.search(rf"^\| `{re.escape(key)}` \|", DOC, re.M):
            missing.append(f"{section}.{key}")
    assert not missing, f"docs/config.md does not document {missing}"
    for name in ("simulator", "settings.train", "seeds", "reward", "hints", "hints.lookahead", "model", "train",
                 "train.bridge", "eval", "sprt", "sweep", "loop"):
        assert f"`[{name}]`" in DOC or f"`[{name}]`," in DOC, name


def test_shipped_configs_load():
    for p in (ROOT / "configs").glob("*.toml"):
        cfg = config.load(p)
        assert cfg.simulator.module or cfg.simulator.library or cfg.simulator.command, p
