# Chess adapter

An AlphaArena Protocol v1 simulator for chess, as a separate Python process: rules from
python-chess, reference bots and position evaluation from Stockfish over UCI at a fixed node
budget. Full documentation: [`docs/chess.md`](../../docs/chess.md). Config: `configs/chess.toml`.

```bash
uv sync --project games/chess            # python-chess into games/chess/.venv
games/chess/tools/fetch-stockfish.sh     # optional: Stockfish 17.1 into target/stockfish/
./alphaarena check configs/chess.toml --games 24
uv run --project games/chess python -m unittest discover -s games/chess/tests
```

| File | Contents |
|---|---|
| `run-adapter` | Launcher: `--stdio`, `--socket PATH [--once]`, or a tool (`openings`, `evaluate`, `match`). |
| `aa_chess/schema.py` | The schema and the settings. |
| `aa_chess/game.py` | One game: rules, frames (binary and JSON), keys, the built-in bots. |
| `aa_chess/sim.py` | Env slots, snapshots, error containment, reference-bot dispatch. |
| `aa_chess/server.py` | The wire protocol over stdin/stdout or a Unix socket. |
| `aa_chess/engine.py` | Stockfish over UCI: fixed nodes, one thread, cleared hash. |
| `aa_chess/openings.py` | The `train` and `heldout` opening books and the seed-to-opening rule. |
| `tools/fetch-stockfish.sh` | Downloads and checksums the official Stockfish 17.1 build. |

This directory is not a Rust crate: it must be listed under `exclude` in the root `Cargo.toml`.
