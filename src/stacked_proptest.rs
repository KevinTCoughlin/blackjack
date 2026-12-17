//! Property tests on a stacked shoe. A seeded shoe rarely deals the hands
//! where the rules get subtle: pairs of aces that draw more aces, a split ten
//! that draws an ace, a player blackjack against an ace, a dealer soft 17. Here
//! the next cards are chosen ranks, so those hands come up in most cases. The
//! shoe still holds every card, so the card checks stay exact.
//!
//! The oracles are the ones in `rules_proptest`, written apart from the game
//! code. Cases default to 256 per property. Set `PROPTEST_CASES` to run more.

use proptest::prelude::*;
use proptest::test_runner::TestCaseError;

use crate::card::Rank;
use crate::config::{DoubleRule, GameConfig};
use crate::game::{Action, GamePhase, GameState, Outcome};
use crate::rules_proptest::{
    best_total, check_after_deal, check_cards, check_dealer, check_finished_hands, check_ledger,
    check_table_rules, config_strategy, natural, soft,
};
use crate::strategy::hint;

/// Ranks weighted towards the ones the rules treat specially.
fn rank_strategy() -> impl Strategy<Value = Rank> {
    prop::sample::select(vec![
        Rank::Ace,
        Rank::Ace,
        Rank::Ace,
        Rank::Ace,
        Rank::Ten,
        Rank::Ten,
        Rank::King,
        Rank::Queen,
        Rank::Jack,
        Rank::Eight,
        Rank::Eight,
        Rank::Two,
        Rank::Three,
        Rank::Four,
        Rank::Five,
        Rank::Six,
        Rank::Six,
        Rank::Seven,
        Rank::Nine,
    ])
}

fn ten_rank() -> impl Strategy<Value = Rank> {
    prop::sample::select(vec![Rank::Ten, Rank::Jack, Rank::Queen, Rank::King])
}

/// A seeded game whose shoe deals these ranks next. The deal takes the player's
/// first card, the dealer's hole card, the player's second, then the upcard.
fn stacked(config: GameConfig, seed: u64, ranks: &[Rank]) -> GameState {
    let mut game = GameState::with_seed(config, seed);
    game.deck.stack(ranks);
    game
}

/// The payout the table owes a settled hand, as a multiple of the bet, from
/// the written rules: a win pays 1:1, a blackjack what the table pays, a
/// surrender returns half. A doubled hand stakes twice the bet.
fn reference_payout(outcome: Outcome, doubled: bool, config: &GameConfig) -> f64 {
    let stake = if doubled { 2.0 } else { 1.0 };
    match outcome {
        Outcome::Win => stake,
        Outcome::Blackjack => f64::from(config.blackjack_pays),
        Outcome::Push => 0.0,
        Outcome::Surrender => -0.5,
        Outcome::Lose | Outcome::Bust => -stake,
    }
}

/// The insurance side bet's result, as a multiple of the main bet: half the bet
/// staked, paid at the insurance odds against a dealer blackjack.
fn reference_insurance(game: &GameState) -> f64 {
    if !game.insurance_bet {
        return 0.0;
    }
    let dealer = game.dealer_hand.cards();
    if dealer.len() == 2 && best_total(dealer) == 21 {
        0.5 * f64::from(game.config.insurance_pays)
    } else {
        -0.5
    }
}

/// Every settled hand is paid what the reference table says, and only an
/// unsplit two-card 21 is ever paid as a blackjack.
fn check_payouts(game: &GameState) -> Result<(), TestCaseError> {
    prop_assert_eq!(game.outcomes.len(), game.player_hands.len());
    for (index, (hand, outcome)) in game.player_hands.iter().zip(&game.outcomes).enumerate() {
        let mut expected = reference_payout(outcome.outcome, hand.is_doubled(), &game.config);
        if index == 0 {
            expected += reference_insurance(game);
        }
        prop_assert!(
            (f64::from(outcome.payout) - expected).abs() < 1e-6,
            "hand {} {:?} {:?} paid {} not {}",
            index,
            hand,
            outcome.outcome,
            outcome.payout,
            expected
        );
        if outcome.outcome == Outcome::Blackjack {
            prop_assert!(natural(hand), "{:?} paid as a blackjack", hand);
        }
        if hand.is_split() {
            prop_assert_ne!(outcome.outcome, Outcome::Blackjack, "split {:?}", hand);
        }
    }
    Ok(())
}

/// Double is offered whenever the written rules allow it. `check_table_rules`
/// checks the other way: it is never offered when they do not.
fn check_double_offered(game: &GameState) -> Result<(), TestCaseError> {
    let GamePhase::PlayerTurn { hand_index } = game.phase else {
        return Ok(());
    };
    let config = &game.config;
    let hand = &game.player_hands[hand_index];
    let total = best_total(hand.cards());
    let split_ace = hand.is_split() && hand.cards()[0].rank == Rank::Ace;
    let hard = !soft(hand.cards());
    let by_total = match config.double_on {
        DoubleRule::Any => true,
        DoubleRule::Hard9To11 => hard && (9..=11).contains(&total),
        DoubleRule::Hard10Or11 => hard && (10..=11).contains(&total),
        DoubleRule::Hard11Only => hard && total == 11,
    };
    let allowed = config.allow_double
        && hand.len() == 2
        && total < 21
        && (!hand.is_split() || config.allow_double_after_split)
        && !(split_ace && !config.allow_hit_split_aces)
        && by_total;
    prop_assert_eq!(
        game.available_actions().contains(&Action::Double),
        allowed,
        "double on {:?}",
        hand
    );
    Ok(())
}

/// Deals and plays a round from a stacked shoe, checking the table rules and
/// the shoe at every step. `choose` picks each move from the legal ones.
fn play(
    mut game: GameState,
    mut choose: impl FnMut(&GameState, &[Action]) -> Action,
) -> Result<GameState, TestCaseError> {
    let dealt = game.apply(Action::Deal);
    prop_assert!(dealt.is_ok(), "{:?}", dealt);
    check_after_deal(&game)?;
    for _ in 0..100 {
        check_cards(&game)?;
        if game.is_finished() {
            check_ledger(&game)?;
            check_dealer(&game)?;
            check_finished_hands(&game)?;
            check_payouts(&game)?;
            prop_assert_eq!(hint(&game), Some(Action::Deal));
            return Ok(game);
        }
        check_table_rules(&game)?;
        check_double_offered(&game)?;
        let actions = game.available_actions();
        prop_assert!(!actions.is_empty(), "no legal action during {}", game.phase);
        // The `?` hint is always a move the table offers.
        let suggested = hint(&game);
        prop_assert!(
            suggested
                .as_ref()
                .is_some_and(|action| actions.contains(action)),
            "hint {:?} from {:?}",
            suggested,
            actions
        );
        let action = choose(&game, &actions);
        let applied = game.apply(action.clone());
        prop_assert!(applied.is_ok(), "legal {} failed: {:?}", action, applied);
    }
    Err(TestCaseError::fail("round did not finish in 100 moves"))
}

fn by_choices(choices: Vec<u8>) -> impl FnMut(&GameState, &[Action]) -> Action {
    let mut index = 0;
    move |_, actions| {
        let choice = usize::from(choices[index % choices.len()]);
        index += 1;
        actions[choice % actions.len()].clone()
    }
}

proptest! {
    #[test]
    fn stacked_rounds_follow_the_rules_and_pay_the_reference_table(
        config in config_strategy(),
        seed in any::<u64>(),
        ranks in prop::collection::vec(rank_strategy(), 4..40),
        choices in prop::collection::vec(any::<u8>(), 1..24),
    ) {
        play(stacked(config, seed, &ranks), by_choices(choices))?;
    }

    #[test]
    fn a_blackjack_against_an_ace_takes_even_money_through_insurance(
        config in config_strategy(),
        seed in any::<u64>(),
        player in ten_rank(),
        hole in rank_strategy(),
        accept in any::<bool>(),
    ) {
        let config = GameConfig { allow_insurance: true, ..config };
        let game = stacked(config.clone(), seed, &[Rank::Ace, hole, player, Rank::Ace]);
        let game = play(game, |_, _| Action::Insurance(accept))?;

        let dealer_blackjack = hole.value() == 10;
        let expected = match (dealer_blackjack, accept) {
            (true, true) => f64::from(config.insurance_pays) / 2.0,
            (true, false) => 0.0,
            (false, true) => f64::from(config.blackjack_pays) - 0.5,
            (false, false) => f64::from(config.blackjack_pays),
        };
        let outcome = &game.outcomes[0];
        prop_assert_eq!(
            outcome.outcome,
            if dealer_blackjack { Outcome::Push } else { Outcome::Blackjack }
        );
        prop_assert!((f64::from(outcome.payout) - expected).abs() < 1e-6, "{}", outcome.payout);
        // At 3:2 with insurance at 2:1, insurance on a blackjack is even money.
        if accept && config.blackjack_pays == 1.5 && config.insurance_pays == 2.0 {
            prop_assert_eq!(outcome.payout, 1.0);
        }
    }

    #[test]
    fn splits_stop_at_the_hand_limit_and_aces_resplit_only_when_allowed(
        config in config_strategy(),
        seed in any::<u64>(),
        pair in rank_strategy(),
        decks in 2u8..=8,
    ) {
        // Every card the player draws is another of the pair, so each hand can
        // be split again until the limit. The dealer shows a 6 over a 10.
        let config = GameConfig { num_decks: decks, ..config };
        let mut ranks = vec![pair, Rank::Ten, pair, Rank::Six];
        ranks.extend(std::iter::repeat_n(pair, 8));
        let game = stacked(config.clone(), seed, &ranks);
        let game = play(game, |_, actions| {
            if actions.contains(&Action::Split) { Action::Split } else { Action::Stand }
        })?;

        let expected = if !config.allow_split {
            1
        } else if pair == Rank::Ace && !config.allow_resplit_aces {
            2
        } else {
            usize::from(config.max_splits)
        };
        prop_assert_eq!(game.player_hands.len(), expected);
        for hand in &game.player_hands {
            prop_assert_eq!(hand.len(), 2);
            prop_assert_eq!(hand.is_split(), expected > 1);
        }
    }

    #[test]
    fn a_split_hand_of_21_is_not_a_blackjack(
        config in config_strategy(),
        seed in any::<u64>(),
        pair in prop::sample::select(vec![Rank::Ace, Rank::King, Rank::Ten]),
        second in rank_strategy(),
    ) {
        // The pair splits; the first hand draws the card that makes 21.
        let config = GameConfig { allow_split: true, ..config };
        let draw = if pair == Rank::Ace { Rank::Queen } else { Rank::Ace };
        let game = stacked(config.clone(), seed, &[pair, Rank::Ten, pair, Rank::Seven, draw, second]);
        let mut split = false;
        let game = play(game, |_, actions| {
            if !split && actions.contains(&Action::Split) {
                split = true;
                Action::Split
            } else {
                Action::Stand
            }
        })?;

        prop_assert!(game.player_hands.len() >= 2);
        let first = &game.player_hands[0];
        prop_assert_eq!(best_total(first.cards()), 21);
        prop_assert_eq!(first.len(), 2);
        prop_assert!(!first.is_blackjack());
        // Against the dealer's 17 a 21 wins even money, never the blackjack payout.
        prop_assert_eq!(game.outcomes[0].outcome, Outcome::Win);
        prop_assert_eq!(game.outcomes[0].payout, 1.0);
    }

    #[test]
    fn the_dealer_hits_soft_17_only_when_the_rules_say_so(
        config in config_strategy(),
        seed in any::<u64>(),
        next in rank_strategy(),
    ) {
        // The dealer holds A-6, a soft 17, against the player's hard 18.
        let game = stacked(config.clone(), seed, &[Rank::Ten, Rank::Ace, Rank::Eight, Rank::Six, next]);
        let game = play(game, |_, actions| {
            if actions.contains(&Action::Stand) { Action::Stand } else { actions[0].clone() }
        })?;

        let drew = game.dealer_hand.len() > 2;
        prop_assert_eq!(drew, !config.dealer_stands_soft_17, "{:?}", game.dealer_hand);
        if drew {
            prop_assert_eq!(game.dealer_hand.cards()[2].rank, next);
        }
    }
}
