# Blackjack

A Unix-philosophy blackjack game with a stateless CLI.

[![License: MIT](https://img.shields.io/badge/License-MIT-yellow.svg)](https://opensource.org/licenses/MIT)

[![ko-fi](https://ko-fi.com/img/githubbutton_sm.svg)](https://ko-fi.com/Q5Q11SKIOF)

## Features

- **Stateless design** - Game state is fully serializable JSON, pipeable between commands
- **Unix composable** - Chain commands: `bj new | bj hit | bj stand`
- **Configurable rules** - Vegas strip defaults, customizable via TOML
- **Colored output** - Red/black suits, colored outcomes (disable with `--no-color`)
- **Demo mode** - Automated play with basic strategy for testing/demos
- **Hints** - Ask what basic strategy would play: `?` in `bj play`, or `bj hint` for a saved game
- **Library + CLI** - Use as a Rust library or standalone CLI

## Installation

This crate isn't published to crates.io (the `blackjack` crate there is an
unrelated project), so install from this repository:

```bash
cargo install --git https://github.com/KevinTCoughlin/blackjack
```

Or build from a local clone:

```bash
git clone https://github.com/KevinTCoughlin/blackjack.git
cd blackjack
cargo install --path .
```

## Quick Start

### Interactive Play

```bash
bj play
```

Controls: `h`=hit, `s`=stand, `d`=double, `p`=split, `u`=surrender,
`y`/`n`=take or decline insurance, `?`=hint, `q`=quit

`?` shows what basic strategy would play, for example
`Hint: basic strategy says stand (s)`.

Every round in a session is dealt from one shoe, which is reshuffled once it
falls to `reshuffle_threshold`.

### Unix-Style (Stateless)

```bash
# Start a new game
bj new

# Pipe state through actions
bj new | bj hit | bj stand

# Deal the next round from the same shoe once a round is finished
bj new | bj stand | bj deal | bj stand

# Save/restore game state without truncating the input before it is read
bj new > game.json
bj hit < game.json > game.next.json && mv game.next.json game.json
bj stand < game.json

# Ask basic strategy for the next move; it prints the bj command to run
bj hint < game.json                     # e.g. "double"
bj $(bj hint < game.json) < game.json   # play the hint
```

### Demo Mode

```bash
# Run 100 games with basic strategy, all dealt from one shoe
bj demo -n 100

# Visual demo with delay between actions
bj demo --delay=500 --verbose

# Reproducible results with seed
bj demo --seed=12345 -n 100
```

### Pretty Output

```bash
bj new -f pretty
```

```
┌─────────────────────────────────────────┐
│              BLACKJACK                  │
├─────────────────────────────────────────┤
│  Dealer: [??] [K♥]          Value: ?   │
│                                         │
│  You:    [A♠] [10♦]        Value: 21   │
│                           BLACKJACK!    │
├─────────────────────────────────────────┤
│  [H]it [S]tand [D]ouble [U]surrender    │
└─────────────────────────────────────────┘
```

## Commands

| Command | Description |
|---------|-------------|
| `bj new` | Start a new game (deal initial cards) |
| `bj deal` | Deal the next round from the same shoe |
| `bj hit` | Take another card |
| `bj stand` | Stop taking cards |
| `bj double` | Double down |
| `bj split` | Split a pair |
| `bj surrender` | Surrender (forfeit half bet) |
| `bj insurance` | Accept/decline insurance |
| `bj hint` | Print the basic strategy move for the game on stdin |
| `bj play` | Interactive play mode |
| `bj demo` | Automated play with basic strategy |
| `bj rules` | Display current rules |

### Common Options

| Option | Description |
|--------|-------------|
| `--no-color` | Disable colored output (global; place before the command) |
| `-f, --format` | Output format for stateless commands: `json` (default) or `pretty` |
| `-c, --config` | TOML config for `new`, `play`, `demo`, and `rules` |
| `--seed` | Reproducible shuffle for `new`, `play`, and `demo`. Each reshuffle gets its own order, derived from the seed, and the seed is saved in the JSON state so piped games reshuffle the same way |

## Configuration

Create a TOML file to customize rules:

```toml
# vegas.toml - Vegas Strip rules
num_decks = 6
dealer_stands_soft_17 = true
blackjack_pays = 1.5
allow_double = true
allow_split = true
allow_surrender = true
surrender_type = "late"
```

```bash
bj new --config=vegas.toml
bj play --config=vegas.toml
```

### All Options

| Option | Default | Description |
|--------|---------|-------------|
| `num_decks` | 6 | Number of decks (1-8) |
| `reshuffle_threshold` | 0.25 | Reshuffle when this % remains |
| `dealer_stands_soft_17` | true | Dealer stands on soft 17 |
| `dealer_peeks` | true | Dealer peeks for blackjack |
| `allow_double` | true | Allow double down |
| `double_on` | "any" | "any", "hard_9_to_11", "hard_10_or_11", "hard_11_only" |
| `allow_double_after_split` | true | Allow double after split |
| `allow_split` | true | Allow splitting pairs |
| `max_splits` | 4 | Maximum hands from splits |
| `allow_resplit_aces` | false | Allow resplitting aces |
| `allow_hit_split_aces` | false | Allow hitting split aces |
| `allow_surrender` | true | Allow surrender |
| `surrender_type` | "late" | "none", "late" (after the dealer checks for blackjack; without a peek, a dealer blackjack takes the whole bet), or "early" (before the check, so it saves half even against a blackjack) |
| `allow_insurance` | true | Allow insurance bet |
| `blackjack_pays` | 1.5 | Blackjack payout (3:2 = 1.5, 6:5 = 1.2) |
| `insurance_pays` | 2.0 | Insurance payout |
| `five_card_charlie` | false | Five cards auto-wins |

## Library Usage

```rust
use blackjack::{GameState, GameConfig, Action};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Create game with default Vegas strip rules
    let mut game = GameState::new(GameConfig::default());

    // Deal initial cards
    game.apply(Action::Deal)?;

    // Play the game
    while !game.is_finished() {
        let actions = game.available_actions();
        if actions.is_empty() {
            break;
        }

        // Your logic to choose an action
        let action = actions[0].clone();
        game.apply(action)?;
    }

    // Check outcomes
    for outcome in &game.outcomes {
        println!("Hand {}: {:?} (payout: {:.1}x)",
            outcome.hand_index,
            outcome.outcome,
            outcome.payout
        );
    }

    // Deal the next round from the same shoe. A settled round lists no
    // available actions, but it accepts `Deal`.
    game.apply(Action::Deal)?;

    Ok(())
}
```

## Testing

```bash
cargo test                          # unit, property and CLI tests
PROPTEST_CASES=100000 cargo test --release --lib rules_proptest
```

`fuzz/` has four [cargo-fuzz](https://github.com/rust-fuzz/cargo-fuzz) targets
(nightly):

- `state_json` feeds saved game state to the stateless commands and `bj hint`;
- `config_toml` loads rules files and plays a round with them;
- `replay` plays a seeded game over many rounds three times, once through JSON
  between moves, and checks the tables match;
- `play_input` types lines at `bj play` and checks every offered command applies.

```bash
cd fuzz && cargo +nightly fuzz run -O state_json -- -max_total_time=300
```

## WezTerm Plugin

For a rich terminal UI experience, check out [wezterm-blackjack](https://github.com/KevinTCoughlin/wezterm-blackjack).

## Support

If you find this useful, consider supporting development:

[![ko-fi](https://ko-fi.com/img/githubbutton_sm.svg)](https://ko-fi.com/Q5Q11SKIOF)

## License

MIT
