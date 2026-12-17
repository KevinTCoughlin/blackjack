//! A seeded game replayed: the same seed, rules and moves must give the same
//! table every time, whether the game stays in memory or goes through JSON
//! between moves as it does between `bj` commands. Each round must keep the
//! shoe whole and settle every hand.
#![no_main]

use blackjack::{Action, DoubleRule, GameConfig, GameState, SurrenderType};
use libfuzzer_sys::fuzz_target;

fn config(bytes: &[u8; 6]) -> GameConfig {
    let flags = u16::from_le_bytes([bytes[0], bytes[1]]);
    let bit = |index: u16| flags & (1 << index) != 0;
    GameConfig {
        num_decks: bytes[2] % 8 + 1,
        reshuffle_threshold: [0.1, 0.2, 0.25, 0.3, 0.4, 0.5][usize::from(bytes[3] % 6)],
        dealer_stands_soft_17: bit(0),
        dealer_peeks: bit(1),
        allow_double: bit(2),
        double_on: [
            DoubleRule::Any,
            DoubleRule::Hard9To11,
            DoubleRule::Hard10Or11,
            DoubleRule::Hard11Only,
        ][usize::from(bytes[4] % 4)],
        allow_double_after_split: bit(3),
        allow_split: bit(4),
        max_splits: bytes[4] / 4 % 3 + 2,
        allow_resplit_aces: bit(5),
        allow_hit_split_aces: bit(6),
        allow_surrender: bit(7),
        surrender_type: [
            SurrenderType::None,
            SurrenderType::Late,
            SurrenderType::Early,
        ][usize::from(bytes[5] % 3)],
        allow_insurance: bit(8),
        blackjack_pays: [1.5, 1.2, 1.0, 2.0][usize::from(bytes[5] / 3 % 4)],
        insurance_pays: if bit(9) { 2.0 } else { 1.5 },
        five_card_charlie: bit(10),
    }
}

/// Plays until `moves` runs out, dealing again after each settled round, and
/// returns the table after every round.
fn play(config: &GameConfig, seed: u64, moves: &[u8], piped: bool) -> Vec<String> {
    let mut game = GameState::with_seed(config.clone(), seed);
    let mut tables = Vec::new();
    let total = game.deck.total();
    for choice in moves {
        if piped {
            let json = serde_json::to_string(&game).expect("a game serializes");
            game = serde_json::from_str(&json).expect("a saved game loads");
        }
        let action = if matches!(game.phase, blackjack::GamePhase::Betting) || game.is_finished() {
            Action::Deal
        } else if *choice == u8::MAX {
            blackjack::hint(&game).expect("a hint during a round")
        } else {
            let actions = game.available_actions();
            assert!(!actions.is_empty(), "stuck in {}", game.phase);
            actions[usize::from(*choice) % actions.len()].clone()
        };
        assert!(
            action == Action::Deal || game.available_actions().contains(&action),
            "{action} is not offered"
        );
        game.apply(action).expect("a legal action applies");
        assert_eq!(game.deck.total(), total, "the shoe changed size");
        let on_table: usize = game
            .player_hands
            .iter()
            .map(|hand| hand.len())
            .sum::<usize>()
            + game.dealer_hand.len();
        assert!(
            on_table + game.deck.remaining() <= total,
            "a card was dealt twice"
        );
        if game.is_finished() {
            assert_eq!(game.outcomes.len(), game.player_hands.len());
            tables.push(serde_json::to_string(&game).expect("a game serializes"));
        }
    }
    tables
}

fuzz_target!(|data: &[u8]| {
    if data.len() < 14 {
        return;
    }
    let (head, moves) = data.split_at(14);
    let mut rules = [0u8; 6];
    rules.copy_from_slice(&head[..6]);
    let mut seed = [0u8; 8];
    seed.copy_from_slice(&head[6..14]);
    let config = config(&rules);
    let seed = u64::from_le_bytes(seed);
    let moves = &moves[..moves.len().min(2_000)];

    let first = play(&config, seed, moves, false);
    assert_eq!(first, play(&config, seed, moves, false), "replay differs");
    assert_eq!(
        first,
        play(&config, seed, moves, true),
        "piped replay differs"
    );
});
