# Pegasus

A Super Mastermind solver: 5 pegs, 8 colours, repeats allowed, 32,768 codes. No dependencies beyond Rust itself.

    cargo run --release -- play          # suggests guesses during a real game
    cargo run --release -- show 47718    # the guesses it makes for one secret
    cargo run --release -- test          # plays all 32,768 codes
    cargo run --release -- build         # searches for a new strategy and tests it
    cargo test --release                 # unit tests

## How it works

1. The opening is fixed, 11223 by default.
2. Every possible next guess is ranked by the estimated total cost of the groups it would leave.
   The estimate comes from measured averages (`PER_CODE` in `src/search.rs`). As a ranking it is about
   as good as entropy; the improvement comes from steps 3 and 4.
3. For the top few guesses, the rest of the game is played out in full, and the cheapest one wins.
   `--width 10,5,2` means 10 guesses tried at turn 2, 5 at turn 3 and 2 from turn 4 on.
4. Sets of up to `--exact` codes are solved exactly by branch and bound.

Guesses that are equivalent by symmetry are scored only once.

`play`, `show` and `test` use `strategy.txt`, which is compiled in. It has one line per secret, listing
the guesses made. To replace it, run `build --save strategy.txt` and compile again.
