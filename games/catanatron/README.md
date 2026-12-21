# Catanatron adapter (optional)

Runs the open-source [Catanatron](https://github.com/bcollazo/catanatron) simulator and its own bots as
an external benchmark for AlphaArena, over the pipe transport of [docs/protocol.md](../../docs/protocol.md).
Full description, hidden-information handling and limitations: [docs/catanatron.md](../../docs/catanatron.md).

The library is not bundled or reimplemented here; this directory holds only the adapter.

```bash
uv sync --locked --project games/catanatron                    # optional dependency, into games/catanatron/.venv
./alphaarena check configs/catanatron.toml --games 32          # from the repository root
bash games/catanatron/tests/smoke.sh                           # adapter tests + AlphaArena end to end
```

| File | What it is |
|---|---|
| `pyproject.toml`, `uv.lock` | The isolated environment: Catanatron pinned to an upstream commit. |
| `run.sh` | Launcher used by `configs/catanatron.toml`: `--stdio`, or `--socket PATH [--once]`. |
| `aa_catanatron/schema.py` | The schema: entities, fields, action types, settings. |
| `aa_catanatron/sim.py` | Catanatron games behind AlphaArena's calls: seats, actions, trade menu, frames, snapshots, bots. |
| `aa_catanatron/server.py` | The wire protocol (section 6). |
| `tests/test_adapter.py` | Tests against the real library: frames, determinism, hidden information, trading, seats, bots, errors, wire. |
| `tests/smoke.sh` | The same through `./alphaarena`: schema, check, bench, eval, a tiny training run. |

Catanatron is GPL-3.0-or-later; see the license note in the documentation before redistributing this
adapter together with it.
