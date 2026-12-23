//! Basic strategy implementation for blackjack.
//!
//! Provides decision-making logic for demo mode and testing.

use crate::card::Rank;
use crate::game::{Action, GameState};
use crate::hand::Hand;

/// Strategy types for automated play.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Strategy {
    /// Basic strategy - statistically optimal play without card counting
    #[default]
    Basic,
    /// Random actions for chaos testing
    Random,
    /// Never bust - stand on 12 or higher
    NeverBust,
}

impl std::str::FromStr for Strategy {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.to_lowercase().as_str() {
            "basic" => Ok(Strategy::Basic),
            "random" => Ok(Strategy::Random),
            "never_bust" | "neverbust" => Ok(Strategy::NeverBust),
            _ => Err(format!("Unknown strategy: {}", s)),
        }
    }
}

/// Decides the next action based on the strategy.
pub fn decide_action(state: &GameState, strategy: Strategy) -> Option<Action> {
    let mut rng = rand::rng();
    decide_action_with_rng(state, strategy, &mut rng)
}

/// Decides the next action using the supplied random number generator.
pub fn decide_action_with_rng<R: rand::Rng + ?Sized>(
    state: &GameState,
    strategy: Strategy,
    rng: &mut R,
) -> Option<Action> {
    if state.validate().is_err() {
        return None;
    }
    let actions = state.available_actions();
    if actions.is_empty() {
        return None;
    }

    let action = match strategy {
        Strategy::Basic => basic_strategy_action(state, &actions),
        Strategy::Random => random_action(&actions, rng),
        Strategy::NeverBust => never_bust_action(state, &actions),
    };
    // Ensure the strategy only ever returns an offered action (for example, an
    // edited save with a split ace on soft 16 that cannot hit falls back to Stand).
    action
        .filter(|action| actions.contains(action))
        .or_else(|| actions.contains(&Action::Stand).then_some(Action::Stand))
}

/// What basic strategy plays next: the hint `bj play` gives for `?` and
/// `bj hint` prints. After a settled round the next move is a deal. Returns
/// `None` for a game no action can be applied to, such as a damaged save.
pub fn hint(state: &GameState) -> Option<Action> {
    if state.is_finished() {
        return Some(Action::Deal);
    }
    if state.validate().is_err() {
        return None;
    }
    let actions = state.available_actions();
    basic_strategy_action(state, &actions)
}

/// Implements basic strategy.
fn basic_strategy_action(state: &GameState, actions: &[Action]) -> Option<Action> {
    // A hand edited into a save can be one the chart never meets, such as a
    // split ace on 16 that takes no hits. Standing is offered on every turn.
    chart_action(state, actions)
        .filter(|action| actions.contains(action))
        .or_else(|| actions.contains(&Action::Stand).then_some(Action::Stand))
}

fn chart_action(state: &GameState, actions: &[Action]) -> Option<Action> {
    // Handle insurance - always decline (basic strategy)
    if actions.contains(&Action::Insurance(false)) {
        return Some(Action::Insurance(false));
    }

    // Handle deal
    if actions.contains(&Action::Deal) {
        return Some(Action::Deal);
    }

    let hand_index = state.current_hand_index()?;
    let hand = &state.player_hands[hand_index];
    let dealer_upcard = state.dealer_upcard();
    let dealer_value = dealer_upcard.value();

    // Check for pair splitting
    if hand.is_pair() && actions.contains(&Action::Split) && should_split(hand, dealer_value) {
        return Some(Action::Split);
    }

    let player_value = hand.value();
    let is_soft = hand.is_soft();

    // Soft hand strategy
    if is_soft {
        return soft_hand_strategy(player_value, dealer_value, hand.len() == 2, actions);
    }

    // Hard hand strategy
    hard_hand_strategy(player_value, dealer_value, hand.len() == 2, actions)
}

/// Determines if a pair should be split.
fn should_split(hand: &Hand, dealer_value: u8) -> bool {
    let card_rank = hand.cards()[0].rank;

    match card_rank {
        // Always split aces and eights
        Rank::Ace | Rank::Eight => true,

        // Never split tens or fives
        Rank::Ten | Rank::Jack | Rank::Queen | Rank::King | Rank::Five => false,

        // Split twos and threes vs 2-7
        Rank::Two | Rank::Three => (2..=7).contains(&dealer_value),

        // Split fours vs 5-6
        Rank::Four => (5..=6).contains(&dealer_value),

        // Split sixes vs 2-6
        Rank::Six => (2..=6).contains(&dealer_value),

        // Split sevens vs 2-7
        Rank::Seven => (2..=7).contains(&dealer_value),

        // Split nines vs 2-9 except 7
        Rank::Nine => (2..=9).contains(&dealer_value) && dealer_value != 7,
    }
}

/// Strategy for soft hands.
fn soft_hand_strategy(
    player_value: u8,
    dealer_value: u8,
    can_double: bool,
    actions: &[Action],
) -> Option<Action> {
    // Soft 19-21: Always stand
    if player_value >= 19 {
        return Some(Action::Stand);
    }

    // Soft 18
    if player_value == 18 {
        // Double vs 3-6
        if can_double && (3..=6).contains(&dealer_value) && actions.contains(&Action::Double) {
            return Some(Action::Double);
        }
        // Stand vs 2-8, including 3-6 when doubling is not allowed
        if (2..=8).contains(&dealer_value) {
            return Some(Action::Stand);
        }
        // Hit vs 9, 10, A
        return Some(Action::Hit);
    }

    // Soft 17
    if player_value == 17 {
        // Double vs 3-6
        if can_double && (3..=6).contains(&dealer_value) && actions.contains(&Action::Double) {
            return Some(Action::Double);
        }
        return Some(Action::Hit);
    }

    // Soft 15-16: Double vs 4-6, else hit
    if (15..=16).contains(&player_value) {
        if can_double && (4..=6).contains(&dealer_value) && actions.contains(&Action::Double) {
            return Some(Action::Double);
        }
        return Some(Action::Hit);
    }

    // Soft 13-14: Double vs 5-6, else hit
    if (13..=14).contains(&player_value) {
        if can_double && (5..=6).contains(&dealer_value) && actions.contains(&Action::Double) {
            return Some(Action::Double);
        }
        return Some(Action::Hit);
    }

    Some(Action::Hit)
}

/// Strategy for hard hands.
fn hard_hand_strategy(
    player_value: u8,
    dealer_value: u8,
    can_double: bool,
    actions: &[Action],
) -> Option<Action> {
    // 17+: Always stand
    if player_value >= 17 {
        return Some(Action::Stand);
    }

    // 13-16: Stand vs 2-6, hit vs 7+
    if (13..=16).contains(&player_value) {
        if (2..=6).contains(&dealer_value) {
            return Some(Action::Stand);
        }
        return Some(Action::Hit);
    }

    // 12: Stand vs 4-6, hit otherwise
    if player_value == 12 {
        if (4..=6).contains(&dealer_value) {
            return Some(Action::Stand);
        }
        return Some(Action::Hit);
    }

    // 11: Always double
    if player_value == 11 {
        if can_double && actions.contains(&Action::Double) {
            return Some(Action::Double);
        }
        return Some(Action::Hit);
    }

    // 10: Double vs 2-9
    if player_value == 10 {
        if can_double && (2..=9).contains(&dealer_value) && actions.contains(&Action::Double) {
            return Some(Action::Double);
        }
        return Some(Action::Hit);
    }

    // 9: Double vs 3-6
    if player_value == 9 {
        if can_double && (3..=6).contains(&dealer_value) && actions.contains(&Action::Double) {
            return Some(Action::Double);
        }
        return Some(Action::Hit);
    }

    // 8 or less: Always hit
    Some(Action::Hit)
}

/// Random strategy for testing.
fn random_action<R: rand::Rng + ?Sized>(actions: &[Action], rng: &mut R) -> Option<Action> {
    use rand::prelude::IndexedRandom;
    use rand::RngExt;

    // Filter out insurance - randomly decide
    let filtered: Vec<_> = actions
        .iter()
        .filter(|a| !matches!(a, Action::Insurance(_)))
        .cloned()
        .collect();

    if filtered.is_empty() {
        // Must be insurance decision
        if rng.random() {
            Some(Action::Insurance(true))
        } else {
            Some(Action::Insurance(false))
        }
    } else {
        filtered.choose(rng).cloned()
    }
}

/// Never bust strategy - very conservative.
fn never_bust_action(state: &GameState, actions: &[Action]) -> Option<Action> {
    // Handle insurance - always decline
    if actions.contains(&Action::Insurance(false)) {
        return Some(Action::Insurance(false));
    }

    // Handle deal
    if actions.contains(&Action::Deal) {
        return Some(Action::Deal);
    }

    let hand_index = state.current_hand_index()?;
    let hand = &state.player_hands[hand_index];

    // Stand on 12 or higher
    if hand.value() >= 12 {
        Some(Action::Stand)
    } else {
        Some(Action::Hit)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::GameConfig;

    #[test]
    fn test_strategy_parse() {
        assert_eq!("basic".parse::<Strategy>().unwrap(), Strategy::Basic);
        assert_eq!("random".parse::<Strategy>().unwrap(), Strategy::Random);
        assert!("invalid".parse::<Strategy>().is_err());
    }

    #[test]
    fn test_basic_strategy_deals() {
        let state = GameState::new(GameConfig::default());
        let action = decide_action(&state, Strategy::Basic);
        assert_eq!(action, Some(Action::Deal));
    }

    /// Soft 18 is "double, else stand" against 3-6. With three cards, or where
    /// doubling is not allowed, basic strategy stands; it never hits.
    #[test]
    fn test_soft_18_stands_against_3_to_6_when_it_cannot_double() {
        use crate::card::{Card, Suit};
        use crate::game::GamePhase;
        use crate::hand::Hand;

        for upcard in [Rank::Three, Rank::Four, Rank::Five, Rank::Six] {
            let mut state = GameState::with_seed(GameConfig::default(), 1);
            let mut hand = Hand::new();
            for rank in [Rank::Ace, Rank::Two, Rank::Five] {
                hand.add_card(Card::new(rank, Suit::Spades));
            }
            state.player_hands = vec![hand];
            state.dealer_hand = Hand::new();
            state
                .dealer_hand
                .add_card(Card::new(Rank::Nine, Suit::Hearts));
            state.dealer_hand.add_card(Card::new(upcard, Suit::Hearts));
            state.phase = GamePhase::PlayerTurn { hand_index: 0 };
            assert!(!state.available_actions().contains(&Action::Double));
            assert_eq!(
                decide_action(&state, Strategy::Basic),
                Some(Action::Stand),
                "soft 18 (A,2,5) vs {upcard:?}"
            );
        }
    }

    #[test]
    fn test_hint_follows_basic_strategy_and_deals_after_a_round() {
        use crate::card::{Card, Suit};
        use crate::game::GamePhase;
        use crate::hand::Hand;

        let mut state = GameState::with_seed(GameConfig::default(), 1);
        assert_eq!(hint(&state), Some(Action::Deal));
        let mut hand = Hand::new();
        hand.add_card(Card::new(Rank::Ten, Suit::Spades));
        hand.add_card(Card::new(Rank::Six, Suit::Clubs));
        state.player_hands = vec![hand];
        state.dealer_hand = Hand::new();
        state
            .dealer_hand
            .add_card(Card::new(Rank::Nine, Suit::Hearts));
        state
            .dealer_hand
            .add_card(Card::new(Rank::Ten, Suit::Hearts));
        state.phase = GamePhase::PlayerTurn { hand_index: 0 };
        // Hard 16 against a 10 hits.
        assert_eq!(hint(&state), Some(Action::Hit));

        state.apply(Action::Stand).unwrap();
        assert!(state.is_finished());
        assert_eq!(hint(&state), Some(Action::Deal));
    }

    #[test]
    fn test_hint_is_offered_even_for_a_hand_the_chart_never_meets() {
        use crate::card::{Card, Suit};
        use crate::game::GamePhase;
        use crate::hand::Hand;

        // A split ace on soft 16 that takes no hits, as a save could be edited.
        let mut state = GameState::with_seed(GameConfig::default(), 1);
        let mut hand = Hand::from_split(Card::new(Rank::Ace, Suit::Spades));
        hand.add_card(Card::new(Rank::Five, Suit::Clubs));
        state.player_hands = vec![hand];
        state.dealer_hand = Hand::new();
        state
            .dealer_hand
            .add_card(Card::new(Rank::Nine, Suit::Hearts));
        state
            .dealer_hand
            .add_card(Card::new(Rank::Ten, Suit::Hearts));
        state.phase = GamePhase::PlayerTurn { hand_index: 0 };
        assert_eq!(state.available_actions(), vec![Action::Stand]);
        assert_eq!(decide_action(&state, Strategy::Basic), Some(Action::Stand));
        assert_eq!(hint(&state), Some(Action::Stand));
    }

    #[test]
    fn test_hint_on_a_damaged_save_is_none() {
        use crate::game::GamePhase;

        // A player turn with no dealer cards: there is no upcard to play against.
        let mut state = GameState::with_seed(GameConfig::default(), 1);
        state.apply(Action::Deal).unwrap();
        state.dealer_hand = crate::hand::Hand::new();
        state.phase = GamePhase::PlayerTurn { hand_index: 0 };
        assert_eq!(hint(&state), None);
    }

    #[test]
    fn test_decide_action_on_a_damaged_save_is_none() {
        use crate::game::GamePhase;

        // A player turn with no dealer cards must return None for every strategy
        // rather than panicking on dealer_upcard() or suggesting an unplayable move.
        let mut state = GameState::with_seed(GameConfig::default(), 1);
        state.apply(Action::Deal).unwrap();
        state.dealer_hand = crate::hand::Hand::new();
        state.phase = GamePhase::PlayerTurn { hand_index: 0 };
        for strategy in [Strategy::Basic, Strategy::Random, Strategy::NeverBust] {
            assert_eq!(decide_action(&state, strategy), None, "{strategy:?}");
        }
    }

    #[test]
    fn test_decide_action_only_returns_legal_actions_on_split_ace_without_hits() {
        use crate::card::{Card, Suit};
        use crate::game::GamePhase;
        use crate::hand::Hand;

        // A split ace on soft 16 that takes no hits only offers Stand; Basic
        // strategy must fall back to Stand instead of returning an illegal Hit.
        let mut state = GameState::with_seed(GameConfig::default(), 1);
        let mut hand = Hand::from_split(Card::new(Rank::Ace, Suit::Spades));
        hand.add_card(Card::new(Rank::Five, Suit::Clubs));
        state.player_hands = vec![hand];
        state.dealer_hand = Hand::new();
        state
            .dealer_hand
            .add_card(Card::new(Rank::Nine, Suit::Hearts));
        state
            .dealer_hand
            .add_card(Card::new(Rank::Ten, Suit::Hearts));
        state.phase = GamePhase::PlayerTurn { hand_index: 0 };
        assert_eq!(state.available_actions(), vec![Action::Stand]);
        assert_eq!(decide_action(&state, Strategy::Basic), Some(Action::Stand));
    }

    #[test]
    fn test_basic_strategy_declines_insurance() {
        let mut state = GameState::with_seed(GameConfig::default(), 99999);
        state.apply(Action::Deal).unwrap();

        if state
            .available_actions()
            .contains(&Action::Insurance(false))
        {
            let action = decide_action(&state, Strategy::Basic);
            assert_eq!(action, Some(Action::Insurance(false)));
        }
    }
}
