# Pushbox

This single-player diagnostic tests whether an agent can plan a delivery without pushing
the crate into an irreversible deadlock. On a 5×5 floor with three blocked squares, move
the worker one square north, south, west or east. Walking into the crate pushes it one
square in the same direction when the destination is free. The worker cannot pull.
Delivering the crate to the dock wins immediately, including on the final move.

| Setting | Range | Default | Effect |
|---|---|---|---|
| `distance` | 1–12 | 6 | Exact minimum number of worker moves needed at reset, including pushes |
| `slack` | 0–32 | 6 | Extra moves allowed beyond that minimum |

At zero slack, every move must preserve a shortest solution. Varying slack alone keeps
the same starting board for each seed. Changing distance can also change the board.
The training config mixes eight distances and the default evaluation fixes distance 6.

## Level generation and scoring

For each seeded wall layout and dock, a reverse breadth-first search starts with all
delivered positions. It enumerates predecessor walks and pushes over pairs of worker and
crate locations. The generator selects uniformly among positions at the requested distance
on the first qualifying board. After 64 unsuccessful boards a fixed, tested layout covers
all distances. Distinct seeds can produce the same puzzle.

The reference bot always takes a move that reduces the exact remaining distance by one.
The policy sees the initial distance setting, slack, remaining moves, cell contents,
coordinates and legal destinations. The solver's current distances stay out of those
observations. Doomed pushes remain legal. Moving into a position that cannot be solved
even with unlimited moves ends the trial immediately with a loss.

Read the terminal scalars `steps`, `pushes`, `deadlock` and `timeout` alongside win rate.
Deadlock and timeout are mutually exclusive. A final irreversible push counts as deadlock.
A timeout means the position would still be solvable with more moves. A run using the
reference bot for search continuations or demonstration labels has access to an exact
solver and should be reported separately from direct play.

## Reproduce

With the AlphaArena engine built, run from the repository root.

```sh
cargo build --locked --release -p aa-pushbox
cargo test --locked -p aa-pushbox
./alphaarena check configs/pushbox.toml
./alphaarena eval configs/pushbox.toml --player reference
for d in 1 3 6 9 12; do
    ./alphaarena eval configs/pushbox.toml --player random --settings distance="$d"
done
./alphaarena train configs/pushbox.toml --run-dir runs/pushbox-smoke \
    --set train.total_updates=3 --set train.learner_threads=2 --set train.actor_threads=1
./alphaarena eval configs/pushbox.toml --player runs/pushbox-smoke
```

Uniform random play won 256, 67, 11, 3 and 0 of 512 validation games at distances
1, 3, 6, 9 and 12 respectively, with slack 6. At distance 6 the reference won all 512
games and one three-update checkpoint won 7. The short run verifies training and evaluation.
It does not establish the strength of a fully trained agent.

The Rust tests check the reference against all allowed starting distances, validate the
encoded frames, and compare the reverse solver with the forward shortest-path recurrence
on every valid worker and crate pair across 40 generated boards.
