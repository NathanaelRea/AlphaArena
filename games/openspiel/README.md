# openspiel: OpenSpiel games for AlphaArena

A Python server that plays [OpenSpiel](https://github.com/google-deepmind/open_spiel) games over the
AlphaArena simulator protocol ([docs/protocol.md](../../docs/protocol.md), section 6). AlphaArena
starts it as a pipe simulator; OpenSpiel is installed only in this directory's own environment.

Guide, schemas, results and limits: [docs/openspiel.md](../../docs/openspiel.md).

```bash
games/openspiel/run --game kuhn_poker --schema                     # first use builds games/openspiel/.venv
games/openspiel/run -m unittest discover -s games/openspiel/tests  # 51 tests, about 17 s
./alphaarena check configs/kuhn_poker.toml --games 200             # AlphaArena's own protocol check
games/openspiel/run -m aa_openspiel.exploit configs/kuhn_poker.toml --player uniform
```

| Path | What |
|---|---|
| `run` | Launcher: builds `.venv` from `uv.lock` on first use, then `python -m aa_openspiel`. |
| `src/aa_openspiel/sim.py` | The simulator: envs, seeded chance, scores, snapshots, errors, planning calls, probe games. |
| `src/aa_openspiel/server.py`, `frames.py` | The wire: messages over stdio or a Unix socket, binary and JSON frames. |
| `src/aa_openspiel/games/` | One encoder per game (`poker.py`, `board.py`, `blackjack.py`) and the tensor fallback. |
| `src/aa_openspiel/exploit.py` | Exploitability of a checkpoint or baseline in Kuhn and Leduc poker. |
| `tests/` | Unit tests, the real server process, and AlphaArena's binary against `configs/*.toml`. |
