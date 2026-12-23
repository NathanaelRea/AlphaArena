# Hidden-world audit for Hextrade and Solitaire

After the [Deckbuilder encounter finding](deckbuilder-audit.md), I checked whether
changing secrets while keeping the player's information fixed changed the policy's
inputs, the bot's move, observation keys or samples made with a fixed RNG seed.
Neither simulator showed a comparable leak in the cases tested. I did find a separate
Solitaire key defect that could split equivalent search nodes.

## Hextrade

The sampler rebuilds opposing hands from the publicly observed resource balance and
bounds imposed by purchases, payments and trade responses. It sorts the remaining
contract deck before shuffling and starts a new dice generator. The initial deck
contains all contracts and completed contracts were public, so the remaining set
is knowable. Its order is hidden.

The new test plays two independent setups with different secret provisions for
every opponent. It also reverses the hidden deck and replaces the future dice stream.
It tests both three and four seats, before a proposal and after all seats accept
a trade requiring two reed. The real state keys differ. Public frames (including
previews), reference moves and observation keys agree. Twelve sampling seeds per
case give identical sampled states across the pair, and every sampled accepting
seat can pay. This checks consistency with public evidence. It does not test whether
the sampler predicts a particular opponent's preferred provisions.

## Solitaire

The sampler sorts the unseen stock and face-down tableau cards together, then
redistributes them without replacement. Cards seen on a previous pass retain
their identities and positions. A new test shuffles the hidden cards independently
of the sampler during play with memory and dead-position detection enabled. It
checks draw sizes 1, 2 and 3. Public frames, including history and stock-access
fields, bot moves, heuristics, loss proofs, observation keys and fixed-seed samples
all agree in the tested pairs.

The previous hash included every slot in a fixed-capacity card stack, even those
past its current length. After recycling the waste, an emptied pile and a fresh
empty pile gave different observation keys despite identical cards, memory and
continuations. The regression test failed on the old code. Stack debug output,
which the key function hashes, now uses only occupied slots, matching stack equality.
This changes the key values across builds. It leaves the rules, policy inputs and
card sampling unchanged. The stale waste slots held previously seen cards. There
was no evidence that they exposed an unseen card.

## Reproduce

```sh
cargo test --locked -p aa-hextrade -p aa-solitaire --lib -- --test-threads=2
cargo clippy --locked -p aa-hextrade -p aa-solitaire --all-targets --no-deps -- -D warnings
```

The library suites passed 20 Hextrade and 55 Solitaire tests. Four manual benchmark
tests were ignored. These checks cover selected positions and sampled histories,
not all possible games.
