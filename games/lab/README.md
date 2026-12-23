# Experimental games

Each game is a Rust stdio simulator using the same [adapter](src/lib.rs) and a separate binary.
Run the following commands at the repository root. Replace `auction` with any game in the table.

```sh
uv run aa build
cargo test --locked -p aa-lab
uv run python -m benchmarks.trials.baselines --out runs/lab-controls --games 256
./alphaarena check configs/auction.toml --games 256
./alphaarena eval configs/auction.toml --player random --opponent random --seeds 256
./alphaarena eval configs/auction.toml --player reference --opponent random --seeds 256
uv run alphaarena playtest configs/auction.toml --budget 5m --out runs/bids
```

For solo games omit `--opponent`. Each config samples difficulties 1 and 2 in training and defaults
to 1 in evaluation. Use `--settings difficulty=3` on new boards for a harder or structurally different
condition. The validation pool is 0–4095. Test seeds 90000–94095 are reserved for a single frozen
evaluation with `--seeds test`. Training starts at 100000. Treat runs with different training seeds
as separate replicates. The built-in random policy is the weak control. Reference players are scripted
heuristics except for the exact one-round auction control. Scores from a reference player alone do
not establish optimal play.

| Config | Rules and what the acting seat sees | Reference and difficulty |
|---|---|---|
| [auction](../../configs/auction.toml) | Two seats bid for goods worth 1 or 3 privately. High bid pays its bid and takes the item, including on a zero bid. A fair coin resolves ties. Only after both commit do bids and profits become public. Higher final profit wins. | Bid 0 or 2 according to value, reducing to 1 against persistent zero bids. Difficulty raises the maximum bid. `rounds` ranges from 1 to 32. |
| [dungeon](../../configs/dungeon.toml) | Four seats share health, mana and armor across four monsters. Each can strike or focus. A guardian shields, a healer restores health, a mage blasts and a rogue can finish a weakened enemy. The team loses on death or four failed rounds in a room. Only the current monster is visible. | Spend mana on defense, healing and burst damage as needed. Difficulty increases enemy damage and later health. Change `power` or rotate the roles with `rotation=0..3`. All four receive the same binary score. |
| [dice](../../configs/dice.toml) | Ten turns to hit a cash target. Harvest the current roll, build a generator, link engines or sell one. The lucky face and current roll are visible. Later rolls are hidden. | Invest early on weak rolls, then collect. Difficulty raises the target. Try `cost=4` and `refund=16` to deliberately make build and recycle profitable. |
| [council](../../configs/council.toml) | One of three seats is a spy. Each knows its own role and a noisy clue. Accusations are public, votes secret. Two votes expose the spy. Successful investigators split the point. | Use clues and corroborating claims, or deflect suspicion as spy. Difficulty raises clue noise. |
| [workers](../../configs/workers.toml) | Two workers per player block five public locations over five rounds. Mine, mint or trade. Initiative alternates and future yields are unknown. Coins plus stock determine the winner. | Value current returns and inventory. Difficulty increases the market price. |
| [draft](../../configs/draft.toml) | Two seats alternate first pick from six packs. Pass two cards for one reply. Both collections and the current pack are public. Red and blue multiply, green gives a triangular bonus. | Weigh own gain against the best reply. Difficulty changes the red-blue multiplier. |
| [expedition](../../configs/expedition.toml) | Survive eight procedurally generated floors. Choose a beast, guard or archer to upgrade power, armor or health. Only the current floor and build are visible. | Compare health after the encounter and future build value. Difficulty increases damage. |
| [territory](../../configs/territory.toml) | Two seats expand on a visible 5×5 grid. Capturing an enemy square needs two adjacent allies. The fort is worth four extra points. | Prioritize the fort, captures and contested borders. Difficulty increases the horizon from 18 to 30 actions. |
| [supply](../../configs/supply.toml) | Manage 12 weeks of demand with a two-week delivery lag. Stock and costs are fixed-point hundredths. The forecast rounds down to whole units. Future demand is hidden. Win at cost ≤4700. | Replenish against the forecast and incoming stock. Difficulty increases the penalty for back orders. |
| [arena](../../configs/arena.toml) | A discrete-event duel. Jab, smash and guard have distinct cooldowns. The earliest ready fighter moves. Simultaneous moves stay private until both commit, then guards and both attacks resolve. Health and clocks are visible. | Exploit cooldowns and finish weak enemies. Difficulty adds simulated input delay. This models game time and does not measure network latency. |

[The auction test](src/auction.rs) enumerates all nine opposing deterministic bidding policies
at difficulty 1 for a single round, both private values per seat and both coin results. The reference
guarantees half the point. Seat symmetry bounds the value from above. A mixture cannot improve
against a fixed policy beyond its best pure response. Repeated bidding is a separate experiment.

Auction, council and arena implement hidden-world resampling. The sampler models unknown commitments
with a prior. Council conditions on the acting seat's clue and role and preserves the claims. It
does not assume a likelihood model for strategic lies. Full-state keys are only for verification.
A public view match tests information isolation, while calibration against actual behavior is a
separate question. See the [research commands](../../docs/automated-playtesting.md).
