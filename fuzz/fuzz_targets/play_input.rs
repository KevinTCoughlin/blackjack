//! What `bj play` does with typed lines: each one is read against the actions
//! the round offers, and a command the round offers must apply. `?` must hint
//! a move the round offers. Any text must give a game or an error, never a
//! panic or a stuck round.
#![no_main]

use blackjack::{hint, parse_play_command, Action, GameConfig, GameState, PlayCommand};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Some((seed, text)) = data.split_first() else {
        return;
    };
    let text = String::from_utf8_lossy(text);
    let mut game = GameState::with_seed(GameConfig::default(), u64::from(*seed));
    game.apply(Action::Deal).expect("the first deal");
    for line in text.lines().take(500) {
        if game.is_finished() {
            // "Play again?" defaults to yes.
            game.apply(Action::Deal).expect("the next deal");
            continue;
        }
        let actions = game.available_actions();
        assert!(!actions.is_empty(), "stuck in {}", game.phase);
        match parse_play_command(line, &actions) {
            PlayCommand::Act(action) => {
                if actions.contains(&action) {
                    game.apply(action).expect("an offered action applies");
                } else {
                    let before = serde_json::to_string(&game).expect("a game serializes");
                    assert!(game.apply(action).is_err(), "an action not offered applied");
                    let after = serde_json::to_string(&game).expect("a game serializes");
                    // Under early surrender, an action not offered still never moves the round.
                    assert_eq!(before, after, "an action not offered changed the game");
                }
            }
            PlayCommand::Hint => {
                let suggested = hint(&game).expect("a hint during a round");
                assert!(actions.contains(&suggested), "hint {suggested} not offered");
            }
            PlayCommand::Quit => break,
            PlayCommand::Unknown => {}
        }
    }
});
