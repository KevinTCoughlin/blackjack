//! Property tests for the rules of a round, each checked against an oracle
//! written apart from the game code: hand totals, settlement in chips, the
//! dealer's draw, determinism, the stateless JSON round trip and corrupt saves.
//!
//! Cases default to 256 per property. Set `PROPTEST_CASES` to run more.

use std::panic::{catch_unwind, AssertUnwindSafe};

use proptest::prelude::*;
use proptest::test_runner::TestCaseError;
use serde_json::Value;

use crate::card::{Card, Rank, Suit};
use crate::config::{DoubleRule, GameConfig, SurrenderType};
use crate::game::{Action, GamePhase, GameState, Outcome};
use crate::hand::Hand;
use crate::output::{format_game_state, OutputFormat};
use crate::strategy::{decide_action_with_rng, Strategy as PlayStrategy};

/// Chips staked on each hand.
const BET: f64 = 10.0;

fn rank_strategy() -> impl Strategy<Value = Rank> {
    (0usize..13).prop_map(|index| Rank::all()[index])
}

fn card_strategy() -> impl Strategy<Value = Card> {
    (rank_strategy(), 0usize..4).prop_map(|(rank, suit)| Card::new(rank, Suit::all()[suit]))
}

fn config_strategy() -> impl Strategy<Value = GameConfig> {
    (
        1u8..=8,
        any::<u16>(),
        2u8..=4,
        0u8..4,
        0u8..3,
        prop::sample::select(vec![1.5f32, 1.2, 1.0, 2.0]),
        prop::sample::select(vec![2.0f32, 1.5]),
    )
        .prop_map(
            |(num_decks, flags, max_splits, double_rule, surrender, bj, insurance)| {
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
                    allow_split: bit(4) || bit(10),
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
                    blackjack_pays: bj,
                    insurance_pays: insurance,
                    ..GameConfig::default()
                }
            },
        )
}

/// Every total the hand can make, counting each ace as 1 or 11.
fn all_totals(cards: &[Card]) -> Vec<u32> {
    let mut totals = vec![0u32];
    for card in cards {
        let values: &[u32] = match card.rank {
            Rank::Ace => &[1, 11],
            rank => &[rank.value() as u32][..],
        };
        totals = totals
            .iter()
            .flat_map(|total| values.iter().map(move |value| total + value))
            .collect();
        totals.sort_unstable();
        totals.dedup();
    }
    totals
}

/// The best total: the highest that does not bust, or else the lowest.
fn best_total(cards: &[Card]) -> u32 {
    let totals = all_totals(cards);
    totals
        .iter()
        .copied()
        .filter(|total| *total <= 21)
        .max()
        .unwrap_or(totals[0])
}

/// A hand is soft when an ace can count as 11 without busting.
fn soft(cards: &[Card]) -> bool {
    let hard: u32 = cards
        .iter()
        .map(|card| match card.rank {
            Rank::Ace => 1,
            rank => rank.value() as u32,
        })
        .sum();
    cards.iter().any(|card| card.rank == Rank::Ace) && hard + 10 <= 21
}

fn dealer_should_hit(cards: &[Card], stands_soft_17: bool) -> bool {
    let total = best_total(cards);
    total < 17 || (total == 17 && soft(cards) && !stands_soft_17)
}

fn natural(hand: &Hand) -> bool {
    hand.len() == 2 && best_total(hand.cards()) == 21 && !hand.is_split()
}

/// What a finished hand settles as, and the chips it returns from its stake.
fn settle(game: &GameState, hand: &Hand) -> (Outcome, f64) {
    let config = &game.config;
    let stake = if hand.is_doubled() { 2.0 * BET } else { BET };
    let dealer = game.dealer_hand.cards();
    let dealer_total = best_total(dealer);
    let dealer_blackjack = dealer.len() == 2 && dealer_total == 21;
    let total = best_total(hand.cards());
    let won = |multiplier: f32| stake + stake * f64::from(multiplier);

    if hand.is_surrendered() {
        // Late surrender comes after the hole-card check; without a peek, a
        // dealer blackjack found at the end still takes the whole bet.
        if dealer_blackjack && config.surrender_type != SurrenderType::Early {
            (Outcome::Lose, 0.0)
        } else {
            (Outcome::Surrender, stake / 2.0)
        }
    } else if total > 21 {
        (Outcome::Bust, 0.0)
    } else if natural(hand) {
        if dealer_blackjack {
            (Outcome::Push, stake)
        } else {
            (Outcome::Blackjack, won(config.blackjack_pays))
        }
    } else if dealer_blackjack {
        (Outcome::Lose, 0.0)
    } else if (config.five_card_charlie && hand.len() >= 5)
        || dealer_total > 21
        || total > dealer_total
    {
        (Outcome::Win, won(1.0))
    } else if total == dealer_total {
        (Outcome::Push, stake)
    } else {
        (Outcome::Lose, 0.0)
    }
}

/// Plays a round, choosing each move from the legal ones.
fn play_round(
    config: &GameConfig,
    seed: u64,
    choices: &[u8],
    round_trip: bool,
) -> Result<GameState, TestCaseError> {
    let mut game = GameState::with_seed(config.clone(), seed);
    let total = game.deck.total();
    prop_assert_eq!(total, 52 * usize::from(config.num_decks));
    let mut choices = choices.iter().cycle();
    for _ in 0..100 {
        if game.is_finished() {
            return Ok(game);
        }
        let actions = game.available_actions();
        prop_assert!(!actions.is_empty(), "no legal action during {}", game.phase);
        let choice = usize::from(*choices.next().unwrap_or(&0));
        let action = actions[choice % actions.len()].clone();
        if round_trip {
            // What `bj <action>` does: read the state from JSON, apply, write.
            let json =
                serde_json::to_string(&game).map_err(|e| TestCaseError::fail(e.to_string()))?;
            game = serde_json::from_str(&json).map_err(|e| TestCaseError::fail(e.to_string()))?;
        }
        if let Err(err) = game.apply(action.clone()) {
            return Err(TestCaseError::fail(format!(
                "legal {action} failed during {}: {err}",
                game.phase
            )));
        }

        // The shoe neither loses nor gains a card.
        let in_play: usize =
            game.player_hands.iter().map(Hand::len).sum::<usize>() + game.dealer_hand.len();
        prop_assert_eq!(in_play + game.deck.remaining(), total);
        prop_assert_eq!(game.deck.total(), total);
        prop_assert_eq!(&game.deck.dealt_cards().len(), &in_play);

        if let GamePhase::PlayerTurn { hand_index } = game.phase {
            let hand = &game.player_hands[hand_index];
            let actions = game.available_actions();
            if hand.is_split() && hand.cards()[0].rank == Rank::Ace && !config.allow_hit_split_aces
            {
                // A split ace that takes no hits is only left open to resplit.
                prop_assert!(actions.contains(&Action::Split), "{:?}", hand);
                prop_assert!(!actions.contains(&Action::Hit));
                prop_assert_eq!(hand.len(), 2);
            }
            if hand.is_pair()
                && config.allow_split
                && game.player_hands.len() < usize::from(config.max_splits)
                && (hand.cards()[0].rank != Rank::Ace
                    || !hand.is_split()
                    || config.allow_resplit_aces)
            {
                prop_assert!(actions.contains(&Action::Split), "{:?}", hand);
            }
        }
    }
    Err(TestCaseError::fail("round did not finish in 100 moves"))
}

proptest! {
    #[test]
    fn hand_totals_match_every_ace_count(
        cards in prop::collection::vec(card_strategy(), 0..12),
        split in any::<bool>(),
    ) {
        let mut hand = if split && !cards.is_empty() {
            Hand::from_split(cards[0])
        } else {
            Hand::new()
        };
        for card in cards.iter().skip(usize::from(split && !cards.is_empty())) {
            hand.add_card(*card);
        }
        let best = best_total(&cards);

        prop_assert_eq!(u32::from(hand.value()), best.min(255));
        // A total over 21 is a bust, and only a bust is over 21.
        prop_assert_eq!(hand.is_bust(), best > 21);
        prop_assert_eq!(hand.is_soft(), soft(&cards));
        prop_assert_eq!(
            hand.is_blackjack(),
            cards.len() == 2 && best == 21 && !(split && !cards.is_empty())
        );
        if hand.is_soft() {
            prop_assert!(hand.value() <= 21);
        }
    }

    #[test]
    fn a_round_settles_like_a_chip_ledger(
        config in config_strategy(),
        seed in any::<u64>(),
        choices in prop::collection::vec(any::<u8>(), 1..24),
    ) {
        let game = play_round(&config, seed, &choices, false)?;

        // The player's chips: every stake leaves the bankroll when it is bet and
        // each settlement returns what the oracle says. What the player is up or
        // down must equal the payouts the game reports, times the bet.
        let start = 1_000.0;
        let mut bankroll = start;
        let mut reported = 0.0f64;
        prop_assert_eq!(game.outcomes.len(), game.player_hands.len());
        for (index, (hand, outcome)) in game.player_hands.iter().zip(&game.outcomes).enumerate() {
            let stake = if hand.is_doubled() { 2.0 * BET } else { BET };
            bankroll -= stake;
            let (expected, returned) = settle(&game, hand);
            prop_assert_eq!(outcome.hand_index, index);
            prop_assert_eq!(outcome.outcome, expected, "hand {} {:?} vs {:?}", index, hand, game.dealer_hand);
            bankroll += returned;
            reported += f64::from(outcome.payout);
        }
        if game.insurance_bet {
            let side = BET / 2.0;
            bankroll -= side;
            let dealer = game.dealer_hand.cards();
            if dealer.len() == 2 && best_total(dealer) == 21 {
                bankroll += side + side * f64::from(game.config.insurance_pays);
            }
        }
        let reported_chips = reported * BET;
        prop_assert!(
            (bankroll - start - reported_chips).abs() < 1e-3,
            "ledger {} vs reported {}",
            bankroll - start,
            reported_chips
        );
    }

    #[test]
    fn the_dealer_draws_by_the_house_rules(
        config in config_strategy(),
        seed in any::<u64>(),
        choices in prop::collection::vec(any::<u8>(), 1..24),
    ) {
        let game = play_round(&config, seed, &choices, false)?;
        let dealer = game.dealer_hand.cards();
        let stands = config.dealer_stands_soft_17;

        // Every card the dealer drew was drawn on a total the rules hit.
        for drawn in 3..=dealer.len() {
            prop_assert!(
                dealer_should_hit(&dealer[..drawn - 1], stands),
                "dealer drew on {:?}",
                &dealer[..drawn - 1]
            );
        }
        // And the dealer plays out whenever a hand still needs beating.
        let dealer_blackjack = dealer.len() == 2 && best_total(dealer) == 21;
        let live = game
            .player_hands
            .iter()
            .any(|hand| !hand.is_bust() && !hand.is_surrendered() && !natural(hand));
        if live && !dealer_blackjack {
            prop_assert!(!dealer_should_hit(dealer, stands), "dealer stopped on {:?}", dealer);
        }
    }

    #[test]
    fn a_seeded_round_is_the_same_through_json(
        config in config_strategy(),
        seed in any::<u64>(),
        choices in prop::collection::vec(any::<u8>(), 1..24),
    ) {
        let first = play_round(&config, seed, &choices, false)?;
        let again = play_round(&config, seed, &choices, false)?;
        let piped = play_round(&config, seed, &choices, true)?;
        let json = |game: &GameState| serde_json::to_string(game).unwrap_or_default();

        prop_assert_eq!(json(&first), json(&again));
        prop_assert_eq!(json(&first), json(&piped));
        prop_assert_eq!(first.dealer_hand.cards(), piped.dealer_hand.cards());
    }

    #[test]
    fn every_demo_strategy_only_picks_legal_actions(
        config in config_strategy(),
        seed in any::<u64>(),
        strategy in prop::sample::select(vec![
            PlayStrategy::Basic,
            PlayStrategy::Random,
            PlayStrategy::NeverBust,
        ]),
    ) {
        // `bj demo` stops with an error if a strategy picks an action the
        // round does not allow.
        use rand::SeedableRng;
        let mut rng = rand_chacha::ChaCha8Rng::seed_from_u64(seed);
        let mut game = GameState::with_seed(config, seed);
        for _ in 0..100 {
            if game.is_finished() {
                break;
            }
            let legal = game.available_actions();
            let action = decide_action_with_rng(&game, strategy, &mut rng);
            prop_assert!(action.is_some(), "no decision during {}", game.phase);
            let action = action.unwrap_or(Action::Stand);
            prop_assert!(legal.contains(&action), "{:?} chose {} from {:?}", strategy, action, legal);
            let applied = game.apply(action);
            prop_assert!(applied.is_ok(), "{:?}", applied);
        }
        prop_assert!(game.is_finished());
    }

    #[test]
    fn corrupt_saves_are_rejected_or_played_without_panicking(
        config in config_strategy(),
        seed in any::<u64>(),
        moves in 0usize..4,
        edits in prop::collection::vec((any::<prop::sample::Index>(), 0u8..12), 1..4),
        action in 0usize..8,
    ) {
        let mut game = GameState::with_seed(config, seed);
        for _ in 0..moves {
            let actions = game.available_actions();
            if let Some(next) = actions.first() {
                let _ = game.apply(next.clone());
            }
        }
        let mut value = serde_json::to_value(&game).map_err(|e| TestCaseError::fail(e.to_string()))?;
        for (index, kind) in &edits {
            let mut paths = Vec::new();
            collect_paths(&value, String::new(), &mut paths);
            let path = index.get(&paths).clone();
            if let Some(slot) = value.pointer_mut(&path) {
                *slot = corrupt(slot, *kind);
            }
        }

        let actions = [
            Action::Deal,
            Action::Hit,
            Action::Stand,
            Action::Double,
            Action::Split,
            Action::Surrender,
            Action::Insurance(true),
            Action::Insurance(false),
        ];
        let action = actions[action].clone();
        let text = value.to_string();
        let result = catch_unwind(AssertUnwindSafe(|| {
            // The stateless CLI: parse, apply, print.
            if let Ok(mut state) = serde_json::from_str::<GameState>(&text) {
                if state.apply(action).is_ok() {
                    format_game_state(&state, OutputFormat::Json);
                    format_game_state(&state, OutputFormat::Pretty);
                }
            }
        }));
        prop_assert!(result.is_ok(), "panicked on {}", text);
    }
}

fn collect_paths(value: &Value, path: String, paths: &mut Vec<String>) {
    paths.push(path.clone());
    match value {
        Value::Array(items) => {
            for (index, item) in items.iter().enumerate() {
                collect_paths(item, format!("{path}/{index}"), paths);
            }
        }
        Value::Object(fields) => {
            for (key, item) in fields {
                collect_paths(item, format!("{path}/{key}"), paths);
            }
        }
        _ => {}
    }
}

fn corrupt(value: &Value, kind: u8) -> Value {
    match kind {
        0 => Value::Null,
        1 => serde_json::json!(0),
        2 => serde_json::json!(-1),
        3 => serde_json::json!(u64::MAX),
        4 => serde_json::json!(255),
        5 => serde_json::json!(1e30),
        6 => serde_json::json!("Ace"),
        7 => serde_json::json!([]),
        8 => serde_json::json!({}),
        9 => match value {
            // Drop the last card of a hand or the shoe.
            Value::Array(items) => Value::Array(items[..items.len().saturating_sub(1)].to_vec()),
            other => other.clone(),
        },
        10 => match value {
            // Repeat an element, e.g. a card or a hand.
            Value::Array(items) => {
                let mut items = items.clone();
                if let Some(first) = items.first().cloned() {
                    items.extend(std::iter::repeat_n(first, 40));
                }
                Value::Array(items)
            }
            other => other.clone(),
        },
        _ => match value {
            Value::Bool(flag) => Value::Bool(!flag),
            Value::Number(number) => {
                serde_json::json!(number.as_u64().map_or(7, |n| n.wrapping_add(1)))
            }
            other => other.clone(),
        },
    }
}
