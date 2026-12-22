# Chess

Chess as an AlphaArena simulator, written in Rust on the shared crate
[`aa-sim`](../../crates/aa-sim): the rules, two opening books, a built-in one-ply bot, and optional
[Stockfish](https://stockfishchess.org) over UCI at a fixed node budget for the reference bots and
position evaluation. AlphaArena loads it in-process (`target/release/libaa_chess.so`). Full
documentation: [`docs/chess.md`](../../docs/chess.md). Config: `configs/chess.toml`.

```bash
cargo build --release -p aa-chess        # the library, chess-server and chess-tool (or: uv run aa build)
cargo test -p aa-chess                   # perft, frames, endings, bots, the server, Stockfish if present
games/chess/tools/fetch-stockfish.sh     # optional: Stockfish 17.1 into target/stockfish/
./alphaarena check configs/chess.toml --games 24
target/release/chess-tool match --a stockfish:100:50 --b greedy --pairs 50
```

| File | Contents |
|---|---|
| `src/board.rs` | The rules on bitboards: legal moves, attacks, draw material, position keys, FEN and SAN. |
| `src/openings.rs` | The `train` and `heldout` opening books and the seed-to-opening rule. |
| `src/game.rs` | One game: openings, automatic draws, the frame, keys, the built-in bots. |
| `src/engine.rs` | Stockfish over UCI: fixed nodes, one thread, cleared hash, a pool of processes. |
| `src/lib.rs` | The schema, the settings and the `aa-sim` bindings (C interface). |
| `src/bin/chess-server.rs` | The out-of-process server: `--stdio`, `--socket PATH [--once]`. |
| `src/bin/chess-tool.rs` | Tools without AlphaArena: `openings`, `evaluate`, `match`. |
| `tools/fetch-stockfish.sh` | Downloads and checksums the official Stockfish 17.1 build. |
