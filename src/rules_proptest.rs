//! Property tests for the rules of a round, each checked against an oracle
//! written apart from the game code: hand totals, settlement in chips, the
//! dealer's draw, determinism, the stateless JSON round trip and corrupt saves.
//! The multi-round properties deal round after round from one shoe: chips and
//! cards are conserved, the shoe reshuffles at its threshold, and a seeded game
//! replays the same, reshuffles included.
//!
//! Cases default to 256 per property. Set `PROPTEST_CASES` to run more.

use std::collections::HashMap;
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
pub(crate) const BET: f64 = 10.0;

fn rank_strategy() -> impl Strategy<Value = Rank> {
    (0usize..13).prop_map(|index| Rank::all()[index])
}

fn card_strategy() -> impl Strategy<Value = Card> {
    (rank_strategy(), 0usize..4).prop_map(|(rank, suit)| Card::new(rank, Suit::all()[suit]))
}

pub(crate) fn config_strategy() -> impl Strategy<Value = GameConfig> {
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
pub(crate) fn best_total(cards: &[Card]) -> u32 {
    let totals = all_totals(cards);
    totals
        .iter()
        .copied()
        .filter(|total| *total <= 21)
        .max()
        .unwrap_or(totals[0])
}

/// A hand is soft when an ace can count as 11 without busting.
pub(crate) fn soft(cards: &[Card]) -> bool {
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

pub(crate) fn natural(hand: &Hand) -> bool {
    hand.len() == 2 && best_total(hand.cards()) == 21 && !hand.is_split()
}

/// What a finished hand settles as, and the chips it returns from its stake.
pub(crate) fn settle(game: &GameState, hand: &Hand) -> (Outcome, f64) {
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

/// Settles a finished round like a chip ledger. Every stake leaves the
/// bankroll when it is bet and each settlement returns what the oracle says.
/// What the player is up or down must equal the payouts the game reports,
/// times the bet. Returns the player's net chips for the round.
pub(crate) fn check_ledger(game: &GameState) -> Result<f64, TestCaseError> {
    prop_assert!(game.is_finished());
    let start = 1_000.0;
    let mut bankroll = start;
    let mut reported = 0.0f64;
    prop_assert_eq!(game.outcomes.len(), game.player_hands.len());
    for (index, (hand, outcome)) in game.player_hands.iter().zip(&game.outcomes).enumerate() {
        let stake = if hand.is_doubled() { 2.0 * BET } else { BET };
        bankroll -= stake;
        let (expected, returned) = settle(game, hand);
        prop_assert_eq!(outcome.hand_index, index);
        prop_assert_eq!(
            outcome.outcome,
            expected,
            "hand {} {:?} vs {:?}",
            index,
            hand,
            game.dealer_hand
        );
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
    Ok(bankroll - start)
}

/// The dealer drew only on totals the house rules hit, and played out whenever
/// a hand still needed beating.
pub(crate) fn check_dealer(game: &GameState) -> Result<(), TestCaseError> {
    let dealer = game.dealer_hand.cards();
    let stands = game.config.dealer_stands_soft_17;
    for drawn in 3..=dealer.len() {
        prop_assert!(
            dealer_should_hit(&dealer[..drawn - 1], stands),
            "dealer drew on {:?}",
            &dealer[..drawn - 1]
        );
    }
    let dealer_blackjack = dealer.len() == 2 && best_total(dealer) == 21;
    let live = game
        .player_hands
        .iter()
        .any(|hand| !hand.is_bust() && !hand.is_surrendered() && !natural(hand));
    if live && !dealer_blackjack {
        prop_assert!(
            !dealer_should_hit(dealer, stands),
            "dealer stopped on {:?}",
            dealer
        );
    }
    Ok(())
}

fn multiset(cards: &[Card]) -> HashMap<Card, usize> {
    let mut counts = HashMap::new();
    for card in cards {
        *counts.entry(*card).or_default() += 1;
    }
    counts
}

/// The shoe always holds `num_decks` full decks, and the cards on the table
/// are among the cards dealt from it.
pub(crate) fn check_cards(game: &GameState) -> Result<(), TestCaseError> {
    let decks = usize::from(game.config.num_decks);
    let shoe = multiset(game.deck.all_cards());
    prop_assert_eq!(game.deck.total(), 52 * decks);
    prop_assert_eq!(shoe.len(), 52);
    prop_assert!(
        shoe.values().all(|count| *count == decks),
        "shoe is not {} full decks",
        decks
    );

    let mut table: Vec<Card> = game
        .player_hands
        .iter()
        .flat_map(|hand| hand.cards().iter().copied())
        .collect();
    table.extend(game.dealer_hand.cards().iter().copied());
    let dealt = multiset(game.deck.dealt_cards());
    for (card, count) in multiset(&table) {
        prop_assert!(
            dealt.get(&card).copied().unwrap_or(0) >= count,
            "{:?} is on the table more often than it was dealt",
            card
        );
    }
    prop_assert!(table.len() + game.deck.remaining() <= game.deck.total());
    Ok(())
}

/// What the table offers at each decision, from the written rules.
pub(crate) fn check_table_rules(game: &GameState) -> Result<(), TestCaseError> {
    let config = &game.config;
    let actions = game.available_actions();
    match game.phase {
        GamePhase::Insurance => {
            prop_assert!(config.allow_insurance);
            prop_assert_eq!(game.dealer_upcard().rank, Rank::Ace);
        }
        GamePhase::PlayerTurn { hand_index } => {
            let hand = &game.player_hands[hand_index];
            let total = best_total(hand.cards());
            let split_ace = hand.is_split() && hand.cards()[0].rank == Rank::Ace;
            prop_assert!(hand.is_active(), "turn on a finished hand {:?}", hand);
            prop_assert!(total <= 21);
            prop_assert!(actions.contains(&Action::Stand));
            prop_assert_eq!(
                actions.contains(&Action::Hit),
                total < 21 && !(split_ace && !config.allow_hit_split_aces),
                "hit on {:?}",
                hand
            );
            if actions.contains(&Action::Double) {
                prop_assert!(config.allow_double);
                prop_assert_eq!(hand.len(), 2);
                prop_assert!(total < 21);
                prop_assert!(!hand.is_split() || config.allow_double_after_split);
                let hard = !soft(hand.cards());
                let allowed = match config.double_on {
                    DoubleRule::Any => true,
                    DoubleRule::Hard9To11 => hard && (9..=11).contains(&total),
                    DoubleRule::Hard10Or11 => hard && (10..=11).contains(&total),
                    DoubleRule::Hard11Only => hard && total == 11,
                };
                prop_assert!(allowed, "double on {:?} under {:?}", hand, config.double_on);
            }
            if actions.contains(&Action::Split) {
                prop_assert!(config.allow_split);
                prop_assert!(hand.len() == 2 && hand.cards()[0].rank == hand.cards()[1].rank);
                prop_assert!(game.player_hands.len() < usize::from(config.max_splits));
                prop_assert!(!split_ace || config.allow_resplit_aces);
            }
            prop_assert_eq!(
                actions.contains(&Action::Surrender),
                config.allow_surrender
                    && config.surrender_type != SurrenderType::None
                    && hand_index == 0
                    && game.player_hands.len() == 1
                    && hand.len() == 2
                    && !hand.is_split()
            );
            // A peeked dealer blackjack never reaches the player's turn.
            if game.dealer_has_blackjack.is_some() {
                prop_assert_eq!(game.dealer_has_blackjack, Some(false));
            }
        }
        _ => prop_assert!(
            !actions.is_empty() || game.is_finished() || game.phase == GamePhase::DealerTurn
        ),
    }
    Ok(())
}

/// Straight after the deal: two cards each, and the round only goes on when
/// nobody has a blackjack that ends it.
pub(crate) fn check_after_deal(game: &GameState) -> Result<(), TestCaseError> {
    let config = &game.config;
    prop_assert_eq!(game.player_hands.len(), 1);
    prop_assert_eq!(game.player_hands[0].len(), 2);
    prop_assert_eq!(game.dealer_hand.len(), 2);
    let upcard = game.dealer_upcard().rank;
    let dealer_natural = best_total(game.dealer_hand.cards()) == 21;
    let player_natural = natural(&game.player_hands[0]);
    let early = config.allow_surrender && config.surrender_type == SurrenderType::Early;
    let offered_insurance = config.allow_insurance && upcard == Rank::Ace;
    prop_assert_eq!(game.phase == GamePhase::Insurance, offered_insurance);
    if !offered_insurance {
        if player_natural {
            prop_assert!(game.is_finished(), "a player blackjack is paid at once");
        } else if dealer_natural && config.dealer_peeks && !early {
            prop_assert!(game.is_finished(), "a peeked blackjack ends the round");
        } else {
            prop_assert_eq!(&game.phase, &GamePhase::PlayerTurn { hand_index: 0 });
        }
    }
    Ok(())
}

/// The shape of every settled hand: a double took one card, a surrender kept
/// two, and a split ace with no hits took exactly one.
pub(crate) fn check_finished_hands(game: &GameState) -> Result<(), TestCaseError> {
    prop_assert_eq!(game.outcomes.len(), game.player_hands.len());
    for hand in &game.player_hands {
        if hand.is_doubled() {
            prop_assert_eq!(hand.len(), 3, "doubled {:?}", hand);
        }
        if hand.is_surrendered() {
            prop_assert_eq!(hand.len(), 2);
            prop_assert_eq!(game.player_hands.len(), 1);
        }
        if hand.is_split() && hand.cards()[0].rank == Rank::Ace && !game.config.allow_hit_split_aces
        {
            prop_assert_eq!(hand.len(), 2, "split ace {:?}", hand);
        }
    }
    prop_assert!(game.player_hands.len() <= usize::from(game.config.max_splits));
    Ok(())
}

/// Every line of the pretty box is 43 columns wide, colour codes aside, unless
/// a hand has more cards than the box can hold.
fn check_pretty_widths(game: &GameState) -> Result<(), TestCaseError> {
    for colour in [false, true] {
        crate::output::set_color_enabled(colour);
        let text = format_game_state(game, OutputFormat::Pretty);
        for line in text.lines() {
            let visible = strip_ansi(line);
            let width = visible.chars().count();
            let is_cards = visible.starts_with("│  Dealer:")
                || visible.starts_with("│  You:")
                || visible.starts_with("│  Hand ");
            if is_cards {
                prop_assert!(width >= 43, "{:?}", visible);
                let cards = visible.matches('[').count();
                if cards <= 5 {
                    prop_assert_eq!(width, 43, "{:?}", visible);
                }
            } else {
                prop_assert_eq!(width, 43, "{:?}\n{}", visible, text);
            }
        }
    }
    Ok(())
}

fn strip_ansi(text: &str) -> String {
    let mut out = String::new();
    let mut escape = false;
    for c in text.chars() {
        if c == '\x1b' {
            escape = true;
        } else if escape {
            escape = c != 'm';
        } else {
            out.push(c);
        }
    }
    out
}

/// One round of a multi-round game, as it stood when it was settled.
struct Round {
    /// Cards left in the shoe just before the deal.
    remaining_before: usize,
    /// The game straight after the deal.
    dealt: GameState,
    /// The settled game.
    settled: GameState,
}

/// Deals `rounds` rounds from one shoe, choosing each move from the legal
/// ones. With `round_trip`, the game goes through JSON before every action,
/// the deals included, as it does between `bj` commands. With `burn_to`, each
/// deal is followed by discarding all but that many cards of the shoe, so the
/// shoe runs out mid-round.
fn play_rounds(
    config: &GameConfig,
    seed: u64,
    choices: &[u8],
    rounds: usize,
    round_trip: bool,
    burn_to: Option<usize>,
) -> Result<Vec<Round>, TestCaseError> {
    let mut game = GameState::with_seed(config.clone(), seed);
    let mut choices = choices.iter().cycle();
    let mut played = Vec::new();
    let through_json = |game: &GameState| -> Result<GameState, TestCaseError> {
        let json = serde_json::to_string(game).map_err(|e| TestCaseError::fail(e.to_string()))?;
        serde_json::from_str(&json).map_err(|e| TestCaseError::fail(e.to_string()))
    };
    for _ in 0..rounds {
        if round_trip {
            game = through_json(&game)?;
        }
        let remaining_before = game.deck.remaining();
        if let Err(err) = game.apply(Action::Deal) {
            return Err(TestCaseError::fail(format!(
                "deal failed during {}: {err}",
                game.phase
            )));
        }
        check_cards(&game)?;
        let dealt = game.clone();
        if let Some(keep) = burn_to {
            while game.deck.remaining() > keep {
                game.deck.draw();
            }
        }
        let mut moves = 0;
        while !game.is_finished() {
            moves += 1;
            prop_assert!(moves <= 100, "round did not finish in 100 moves");
            let actions = game.available_actions();
            prop_assert!(!actions.is_empty(), "no legal action during {}", game.phase);
            let choice = usize::from(*choices.next().unwrap_or(&0));
            let action = actions[choice % actions.len()].clone();
            if round_trip {
                game = through_json(&game)?;
            }
            if let Err(err) = game.apply(action.clone()) {
                return Err(TestCaseError::fail(format!(
                    "legal {action} failed during {}: {err}",
                    game.phase
                )));
            }
            check_cards(&game)?;
        }
        played.push(Round {
            remaining_before,
            dealt,
            settled: game.clone(),
        });
    }
    Ok(played)
}

/// A config that deals from a small shoe now and then, so reshuffles and an
/// empty shoe mid-round both come up.
fn shoe_config_strategy() -> impl Strategy<Value = GameConfig> {
    (
        config_strategy(),
        prop::sample::select(vec![1u8, 1, 2, 6, 8]),
        prop::sample::select(vec![0.1f32, 0.2, 0.25, 0.3, 0.4, 0.5]),
    )
        .prop_map(|(config, num_decks, reshuffle_threshold)| GameConfig {
            num_decks,
            reshuffle_threshold,
            ..config
        })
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

        check_ledger(&game)?;
    }

    #[test]
    fn the_dealer_draws_by_the_house_rules(
        config in config_strategy(),
        seed in any::<u64>(),
        choices in prop::collection::vec(any::<u8>(), 1..24),
    ) {
        let game = play_round(&config, seed, &choices, false)?;
        check_dealer(&game)?;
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
    fn many_rounds_conserve_chips_and_cards(
        config in shoe_config_strategy(),
        seed in any::<u64>(),
        choices in prop::collection::vec(any::<u8>(), 1..24),
        rounds in 2usize..40,
        burn_to in prop::option::of(0usize..6),
    ) {
        // `play_rounds` checks the cards after every action. Each round must
        // also settle like a chip ledger on its own, and the dealer must keep
        // to the house rules even when the shoe runs out mid-round.
        let played = play_rounds(&config, seed, &choices, rounds, false, burn_to)?;
        prop_assert_eq!(played.len(), rounds);
        for round in &played {
            check_ledger(&round.settled)?;
            check_dealer(&round.settled)?;
        }
    }

    #[test]
    fn the_shoe_reshuffles_at_its_threshold(
        config in shoe_config_strategy(),
        seed in any::<u64>(),
        choices in prop::collection::vec(any::<u8>(), 1..24),
        rounds in 2usize..40,
    ) {
        let played = play_rounds(&config, seed, &choices, rounds, false, None)?;
        let mut orders: Vec<Vec<Card>> = vec![];
        for (index, round) in played.iter().enumerate() {
            let total = round.dealt.deck.total();
            let due = round.remaining_before as f32 / total as f32 <= config.reshuffle_threshold;
            if index == 0 || due {
                // A fresh or reshuffled shoe: the deal took the first four cards.
                prop_assert_eq!(round.dealt.deck.remaining(), total - 4, "round {}", index);
                orders.push(round.dealt.deck.all_cards().to_vec());
            } else {
                // Above the threshold the round continues the shoe.
                prop_assert_eq!(
                    round.dealt.deck.remaining(),
                    round.remaining_before - 4,
                    "round {}",
                    index
                );
            }
        }
        // A seeded shoe gets a new order at each reshuffle.
        for (index, order) in orders.iter().enumerate() {
            for earlier in &orders[..index] {
                prop_assert_ne!(order, earlier, "reshuffle {} repeated an earlier shoe", index);
            }
        }
    }

    #[test]
    fn a_seeded_multi_round_game_replays_the_same(
        config in shoe_config_strategy(),
        seed in any::<u64>(),
        choices in prop::collection::vec(any::<u8>(), 1..24),
        rounds in 2usize..30,
        burn_to in prop::option::of(0usize..6),
    ) {
        let first = play_rounds(&config, seed, &choices, rounds, false, burn_to)?;
        let again = play_rounds(&config, seed, &choices, rounds, false, burn_to)?;
        let piped = play_rounds(&config, seed, &choices, rounds, true, burn_to)?;
        let json = |game: &GameState| serde_json::to_string(game).unwrap_or_default();
        for (index, round) in first.iter().enumerate() {
            prop_assert_eq!(json(&round.settled), json(&again[index].settled), "round {}", index);
            prop_assert_eq!(json(&round.settled), json(&piped[index].settled), "round {}", index);
        }
    }

    #[test]
    fn every_round_follows_the_table_rules(
        config in config_strategy(),
        seed in any::<u64>(),
        choices in prop::collection::vec(any::<u8>(), 1..24),
    ) {
        let mut game = GameState::with_seed(config.clone(), seed);
        let mut choices = choices.iter().cycle();
        let mut dealt = false;
        for _ in 0..100 {
            if game.is_finished() && dealt {
                break;
            }
            check_table_rules(&game)?;
            check_pretty_widths(&game)?;
            let actions = game.available_actions();
            let action = if game.is_finished() || matches!(game.phase, GamePhase::Betting) {
                Action::Deal
            } else {
                let choice = usize::from(*choices.next().unwrap_or(&0));
                actions[choice % actions.len()].clone()
            };
            let before = game.phase.clone();
            let applied = game.apply(action.clone());
            prop_assert!(applied.is_ok(), "{} during {}: {:?}", action, before, applied);
            if action == Action::Deal {
                dealt = true;
                check_after_deal(&game)?;
            }
        }
        prop_assert!(game.is_finished());
        check_table_rules(&game)?;
        check_pretty_widths(&game)?;
        check_finished_hands(&game)?;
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
