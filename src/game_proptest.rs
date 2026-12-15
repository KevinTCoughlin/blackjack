//! Property tests for [`GameState::apply`](crate::GameState::apply).
//!
//! A legal action sequence must conserve the shoe, keep every hand total in
//! the range a single draw from a non-bust hand can reach, and never panic.
//! Once a round is finished, only a deal moves on, to the next round from the
//! same shoe; every other action leaves the settled round unchanged.

use std::collections::HashMap;
use std::panic::{catch_unwind, AssertUnwindSafe};

use proptest::prelude::*;
use proptest::test_runner::TestCaseError;

use crate::card::{Card, Rank};
use crate::config::{DoubleRule, GameConfig, SurrenderType};
use crate::game::{Action, GamePhase, GameState};
use crate::hand::Hand;

fn config_strategy() -> impl Strategy<Value = GameConfig> {
    (1u8..=8, any::<u16>(), 2u8..=4, 0u8..4, 0u8..3).prop_map(
        |(num_decks, flags, max_splits, double_rule, surrender)| {
            let bit = |index: u16| flags & (1 << index) != 0;
            GameConfig {
                num_decks,
                dealer_stands_soft_17: bit(0),
                dealer_peeks: bit(1),
                allow_double: bit(2),
                double_on: match double_rule {
                    0 => DoubleRule::Any,
                    1 => DoubleRule::Hard9To11,
                    2 => DoubleRule::Hard10Or11,
                    _ => DoubleRule::Hard11Only,
                },
                allow_double_after_split: bit(3),
                allow_split: bit(4),
                max_splits,
                allow_resplit_aces: bit(5),
                allow_hit_split_aces: bit(6),
                allow_surrender: bit(7),
                surrender_type: match surrender {
                    0 => SurrenderType::None,
                    1 => SurrenderType::Late,
                    _ => SurrenderType::Early,
                },
                allow_insurance: bit(8),
                five_card_charlie: bit(9),
                ..GameConfig::default()
            }
        },
    )
}

fn all_actions() -> [Action; 8] {
    [
        Action::Deal,
        Action::Hit,
        Action::Stand,
        Action::Double,
        Action::Split,
        Action::Surrender,
        Action::Insurance(true),
        Action::Insurance(false),
    ]
}

fn snapshot(game: &GameState) -> Result<String, TestCaseError> {
    serde_json::to_string(game).map_err(|err| TestCaseError::fail(err.to_string()))
}

fn try_apply(
    game: &mut GameState,
    action: Action,
) -> Result<Result<(), crate::game::GameError>, TestCaseError> {
    let label = action.to_string();
    match catch_unwind(AssertUnwindSafe(|| game.apply(action))) {
        Ok(result) => Ok(result),
        Err(_) => Err(TestCaseError::fail(format!("apply panicked on {label}"))),
    }
}

fn multiset(cards: &[Card]) -> HashMap<Card, usize> {
    let mut counts = HashMap::new();
    for card in cards {
        *counts.entry(*card).or_default() += 1;
    }
    counts
}

fn assert_total(hand: &Hand) -> Result<(), TestCaseError> {
    let value = hand.value();
    if hand.is_empty() {
        prop_assert_eq!(value, 0);
        prop_assert!(!hand.is_bust());
        return Ok(());
    }
    // A legal hit starts from 20 or less and adds at most a ten.
    prop_assert!(
        (2..=30).contains(&value),
        "hand total {} is outside 2..=30",
        value
    );
    prop_assert_eq!(hand.is_bust(), value > 21);
    if hand.is_soft() {
        prop_assert!(value <= 21);
        prop_assert!(hand.cards().iter().any(|card| card.rank == Rank::Ace));
    }
    Ok(())
}

fn assert_invariants(game: &GameState) -> Result<(), TestCaseError> {
    let mut in_play = Vec::new();
    for hand in &game.player_hands {
        in_play.extend(hand.cards().iter().copied());
    }
    in_play.extend(game.dealer_hand.cards().iter().copied());
    let dealt = game.deck.dealt_cards();
    prop_assert_eq!(
        multiset(&in_play),
        multiset(dealt),
        "cards in play are not the cards dealt from the shoe"
    );
    prop_assert_eq!(in_play.len() + game.deck.remaining(), game.deck.total());
    prop_assert_eq!(game.deck.total(), 52 * usize::from(game.config.num_decks));
    prop_assert!(game.player_hands.len() <= usize::from(game.config.max_splits));

    if game.is_finished() {
        prop_assert!(!game.player_hands.is_empty());
        prop_assert!(game.dealer_hand.len() >= 2);
        prop_assert_eq!(game.outcomes.len(), game.player_hands.len());
        for (index, outcome) in game.outcomes.iter().enumerate() {
            prop_assert_eq!(outcome.hand_index, index);
            prop_assert!(outcome.payout.is_finite());
        }
    } else {
        prop_assert!(game.outcomes.is_empty());
    }

    match game.phase {
        GamePhase::Betting => {
            prop_assert!(game.player_hands.is_empty());
            prop_assert!(game.dealer_hand.is_empty());
        }
        GamePhase::Insurance => {
            prop_assert_eq!(game.player_hands.len(), 1);
            prop_assert_eq!(game.dealer_hand.len(), 2);
            prop_assert_eq!(game.dealer_upcard().rank, Rank::Ace);
        }
        GamePhase::PlayerTurn { hand_index } => {
            prop_assert!(hand_index < game.player_hands.len());
            prop_assert!(game.player_hands[hand_index].is_active());
            prop_assert!(game.dealer_hand.len() >= 2);
            prop_assert_ne!(
                game.dealer_has_blackjack,
                Some(true),
                "the player is still to act against a known dealer blackjack"
            );
        }
        GamePhase::DealerTurn => {
            prop_assert!(false, "dealer turn returns from apply already finished");
        }
        GamePhase::Finished => {
            prop_assert!(game.available_actions().is_empty());
        }
    }

    if !matches!(game.phase, GamePhase::Betting) {
        for hand in &game.player_hands {
            prop_assert!(hand.len() >= 2);
            assert_total(hand)?;
        }
        assert_total(&game.dealer_hand)?;
    }

    Ok(())
}

fn apply_legal(game: &mut GameState, choice: usize) -> Result<(), TestCaseError> {
    let actions = game.available_actions();
    prop_assert!(!actions.is_empty(), "no legal action while {}", game.phase);
    let before = snapshot(game)?;
    let start = choice % actions.len();
    let mut last_error = String::new();
    for offset in 0..actions.len() {
        let action = actions[(start + offset) % actions.len()].clone();
        match try_apply(game, action.clone())? {
            Ok(()) => return Ok(()),
            Err(err) => {
                prop_assert_eq!(
                    snapshot(game)?,
                    before.clone(),
                    "{} failed and changed the game",
                    action
                );
                last_error = err.to_string();
            }
        }
    }
    Err(TestCaseError::fail(format!(
        "every legal action failed during {}: {last_error}",
        game.phase
    )))
}

fn assert_terminal(game: &GameState) -> Result<(), TestCaseError> {
    prop_assert!(game.is_finished());
    prop_assert!(game.available_actions().is_empty());
    let before = snapshot(game)?;
    for action in all_actions() {
        let mut next = game.clone();
        match try_apply(&mut next, action.clone())? {
            Ok(()) if action == Action::Deal => {
                // Deal starts the next round from the same shoe, reshuffled
                // if it had fallen to the threshold.
                let left = if game.deck.needs_reshuffle() {
                    game.deck.total()
                } else {
                    game.deck.remaining()
                };
                prop_assert_eq!(next.deck.remaining() + 4, left);
                prop_assert_eq!(next.player_hands.len(), 1);
                prop_assert_eq!(next.dealer_hand.len(), 2);
                prop_assert_eq!(next.deck.total(), game.deck.total());
            }
            Ok(()) => {
                return Err(TestCaseError::fail(format!(
                    "finished game accepted {action}"
                )));
            }
            Err(_) => {
                prop_assert!(next.is_finished(), "{} left the finished state", action);
                prop_assert_eq!(
                    snapshot(&next)?,
                    before.clone(),
                    "{} changed a finished game",
                    action
                );
            }
        }
    }
    Ok(())
}

fn play(
    config: &GameConfig,
    seed: u64,
    choices: &[u8],
    burn_shoe: bool,
) -> Result<(), TestCaseError> {
    let mut game = GameState::with_seed(config.clone(), seed);
    assert_invariants(&game)?;
    if burn_shoe {
        while game.deck.draw().is_some() {}
    }

    for choice in choices {
        if game.is_finished() {
            break;
        }
        let action = all_actions()[usize::from(*choice) % all_actions().len()].clone();
        let legal = game.available_actions();
        let before = snapshot(&game)?;
        let phase = game.phase.clone();
        match try_apply(&mut game, action.clone())? {
            Ok(()) => {
                prop_assert!(
                    legal.contains(&action),
                    "{} is not legal during {} but apply accepted it",
                    action,
                    phase
                );
                assert_invariants(&game)?;
            }
            Err(_) => {
                prop_assert_eq!(
                    snapshot(&game)?,
                    before,
                    "{} failed and changed the game",
                    action
                );
            }
        }
        if game.is_finished() {
            break;
        }
        apply_legal(&mut game, usize::from(*choice))?;
        assert_invariants(&game)?;
    }

    let mut steps = 0;
    while !game.is_finished() {
        steps += 1;
        prop_assert!(steps <= 80, "game did not finish from {}", game.phase);
        apply_legal(&mut game, 0)?;
        assert_invariants(&game)?;
    }
    assert_terminal(&game)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test]
    fn legal_sequences_preserve_invariants(
        seed in any::<u64>(),
        config in config_strategy(),
        choices in prop::collection::vec(any::<u8>(), 32),
        burn_shoe in any::<bool>(),
    ) {
        play(&config, seed, &choices, burn_shoe)?;
    }
}
