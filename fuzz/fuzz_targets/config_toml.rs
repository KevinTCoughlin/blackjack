//! A rules file passed with `--config`: an invalid one is an error, and a valid
//! one deals and plays a round to the end.
#![no_main]

use blackjack::{Action, GameConfig, GameState};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    let Ok(config) = GameConfig::from_toml(text) else {
        return;
    };
    let mut game = GameState::with_seed(config, data.len() as u64);
    if game.apply(Action::Deal).is_err() {
        return;
    }
    for step in 0..64 {
        let actions = game.available_actions();
        let Some(action) = actions.get(step % actions.len().max(1)).cloned() else {
            break;
        };
        game.apply(action).expect("a legal action applies");
    }
    assert!(game.is_finished());
});
