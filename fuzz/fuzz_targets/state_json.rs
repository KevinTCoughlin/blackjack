//! What `bj hit`, `bj stand` and the other stateless commands do with stdin:
//! parse a saved game, apply an action and print the result. Any input must
//! give an error or a game, never a panic.
#![no_main]

use blackjack::{format_game_state, Action, GameState, OutputFormat};
use libfuzzer_sys::fuzz_target;

const ACTIONS: [Action; 8] = [
    Action::Deal,
    Action::Hit,
    Action::Stand,
    Action::Double,
    Action::Split,
    Action::Surrender,
    Action::Insurance(true),
    Action::Insurance(false),
];

fuzz_target!(|data: &[u8]| {
    let Some((choice, json)) = data.split_first() else {
        return;
    };
    let Ok(mut state) = serde_json::from_slice::<GameState>(json) else {
        return;
    };
    // `bj hint`: a move the saved game offers, or none.
    if let Some(suggested) = blackjack::hint(&state) {
        assert!(
            suggested == Action::Deal || state.available_actions().contains(&suggested),
            "hint {suggested} not offered"
        );
    }
    let action = ACTIONS[usize::from(*choice) % ACTIONS.len()].clone();
    if state.apply(action).is_ok() {
        format_game_state(&state, OutputFormat::Json);
        format_game_state(&state, OutputFormat::Pretty);
    }
});
