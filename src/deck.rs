//! Deck management for blackjack.
//!
//! Supports multi-deck shoes with configurable reshuffle thresholds.

use rand::seq::SliceRandom;
use rand::SeedableRng;
use rand_chacha::ChaCha8Rng;
use serde::{Deserialize, Serialize};

use crate::card::{Card, Rank, Suit};

/// A deck (or shoe) of cards for blackjack.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Deck {
    cards: Vec<Card>,
    dealt: usize,
    num_decks: u8,
    reshuffle_threshold: f32,
    /// The seed of a reproducible shoe. It is saved with the game, so a seeded
    /// game reshuffles the same way after a JSON round trip.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    rng_seed: Option<u64>,
    /// How many times the shoe has been shuffled. A seeded shoe's shuffle `n`
    /// draws from ChaCha stream `n` of the seed, so every reshuffle gives a new
    /// order while the first shuffle stays what the seed always gave. Saves
    /// from before this field load with 0.
    #[serde(default)]
    shuffles: u64,
}

impl Deck {
    /// Creates a new shuffled deck with the specified number of standard 52-card decks.
    pub fn new(num_decks: u8) -> Self {
        let mut deck = Deck {
            cards: Vec::with_capacity(52 * num_decks as usize),
            dealt: 0,
            num_decks,
            reshuffle_threshold: 0.25,
            rng_seed: None,
            shuffles: 0,
        };
        deck.reset_and_shuffle();
        deck
    }

    /// Creates a new deck with a specific seed for reproducible shuffling.
    pub fn with_seed(num_decks: u8, seed: u64) -> Self {
        let mut deck = Deck {
            cards: Vec::with_capacity(52 * num_decks as usize),
            dealt: 0,
            num_decks,
            reshuffle_threshold: 0.25,
            rng_seed: Some(seed),
            shuffles: 0,
        };
        deck.reset_and_shuffle();
        deck
    }

    /// Sets the reshuffle threshold (percentage of deck that triggers reshuffle).
    pub fn with_reshuffle_threshold(mut self, threshold: f32) -> Self {
        self.reshuffle_threshold = threshold.clamp(0.1, 0.5);
        self
    }

    /// Resets and shuffles the deck.
    fn reset_and_shuffle(&mut self) {
        self.cards.clear();
        for _ in 0..self.num_decks {
            for suit in Suit::all() {
                for rank in Rank::all() {
                    self.cards.push(Card::new(rank, suit));
                }
            }
        }
        self.dealt = 0;
        self.shuffle();
    }

    /// Shuffles the remaining undealt cards using Fisher-Yates algorithm.
    ///
    /// A seeded shoe takes each shuffle from its own ChaCha stream of the seed,
    /// so shuffles are reproducible but never repeat one another.
    pub fn shuffle(&mut self) {
        let dealt = self.dealt.min(self.cards.len());
        let remaining = &mut self.cards[dealt..];
        if let Some(seed) = self.rng_seed {
            let mut rng = ChaCha8Rng::seed_from_u64(seed);
            rng.set_stream(self.shuffles);
            remaining.shuffle(&mut rng);
        } else {
            let mut rng = rand::rng();
            remaining.shuffle(&mut rng);
        }
        self.shuffles = self.shuffles.wrapping_add(1);
    }

    /// Draws a card from the deck.
    /// Returns None if the deck is exhausted.
    pub fn draw(&mut self) -> Option<Card> {
        if self.dealt < self.cards.len() {
            let card = self.cards[self.dealt];
            self.dealt += 1;
            Some(card)
        } else {
            None
        }
    }

    /// Checks if the deck needs reshuffling based on the threshold.
    pub fn needs_reshuffle(&self) -> bool {
        let remaining = self.cards.len().saturating_sub(self.dealt);
        let total = self.cards.len();
        if total == 0 || self.dealt > total {
            return true;
        }
        (remaining as f32 / total as f32) <= self.reshuffle_threshold
    }

    /// Reshuffles all cards back into the deck.
    pub fn reshuffle(&mut self) {
        self.reset_and_shuffle();
    }

    /// Shuffles the discards into a shoe that ran out mid-round. The cards on
    /// the table (`in_play`) stay dealt; every other dealt card goes back in.
    /// Does nothing if there is nothing to shuffle back.
    pub(crate) fn reshuffle_discards(&mut self, in_play: &[Card]) {
        let dealt = self.dealt.min(self.cards.len());
        let mut table = in_play.to_vec();
        let mut held = Vec::with_capacity(table.len());
        let mut discards = Vec::new();
        for card in &self.cards[..dealt] {
            if let Some(index) = table.iter().position(|on_table| on_table == card) {
                table.swap_remove(index);
                held.push(*card);
            } else {
                discards.push(*card);
            }
        }
        if discards.is_empty() {
            return;
        }
        let undealt = self.cards.split_off(dealt);
        self.cards = held;
        self.dealt = self.cards.len();
        self.cards.extend(undealt);
        self.cards.extend(discards);
        self.shuffle();
    }

    /// Returns the number of cards remaining in the deck.
    pub fn remaining(&self) -> usize {
        self.cards.len().saturating_sub(self.dealt)
    }

    /// Cards dealt from the front of the shoe, in order.
    #[cfg(test)]
    pub(crate) fn dealt_cards(&self) -> &[Card] {
        &self.cards[..self.dealt]
    }

    /// Every card in the shoe, dealt or not.
    #[cfg(test)]
    pub(crate) fn all_cards(&self) -> &[Card] {
        &self.cards
    }

    /// Stacks the undealt part of the shoe so the next cards drawn have these
    /// ranks, in order, taking the first card of each rank still in the shoe.
    /// A rank the shoe has run out of is skipped. The shoe keeps every card.
    #[cfg(test)]
    pub(crate) fn stack(&mut self, ranks: &[Rank]) {
        let mut next = self.dealt.min(self.cards.len());
        for rank in ranks {
            if let Some(offset) = self.cards[next..].iter().position(|c| c.rank == *rank) {
                self.cards[next..].swap(0, offset);
                next += 1;
            }
        }
    }

    /// Returns the total number of cards in the deck.
    pub fn total(&self) -> usize {
        self.cards.len()
    }

    /// Returns the number of decks in this shoe.
    pub fn num_decks(&self) -> u8 {
        self.num_decks
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_deck_creation() {
        let deck = Deck::new(1);
        assert_eq!(deck.total(), 52);
        assert_eq!(deck.remaining(), 52);
    }

    #[test]
    fn test_multi_deck() {
        let deck = Deck::new(6);
        assert_eq!(deck.total(), 312);
        assert_eq!(deck.remaining(), 312);
    }

    #[test]
    fn test_draw_card() {
        let mut deck = Deck::new(1);
        let card = deck.draw();
        assert!(card.is_some());
        assert_eq!(deck.remaining(), 51);
    }

    #[test]
    fn test_draw_all_cards() {
        let mut deck = Deck::new(1);
        for _ in 0..52 {
            assert!(deck.draw().is_some());
        }
        assert!(deck.draw().is_none());
        assert_eq!(deck.remaining(), 0);
    }

    #[test]
    fn test_needs_reshuffle() {
        let mut deck = Deck::new(1).with_reshuffle_threshold(0.25);
        // Draw 39 cards (75% of deck), leaving 13 (25%)
        for _ in 0..39 {
            deck.draw();
        }
        assert!(deck.needs_reshuffle());
    }

    #[test]
    fn test_reshuffle() {
        let mut deck = Deck::new(1);
        for _ in 0..26 {
            deck.draw();
        }
        assert_eq!(deck.remaining(), 26);
        deck.reshuffle();
        assert_eq!(deck.remaining(), 52);
    }

    #[test]
    fn test_seeded_deck_reproducibility() {
        let mut deck1 = Deck::with_seed(1, 12345);
        let mut deck2 = Deck::with_seed(1, 12345);

        for _ in 0..10 {
            assert_eq!(deck1.draw(), deck2.draw());
        }
    }

    #[test]
    fn test_seeded_deck_different_seeds() {
        let mut deck1 = Deck::with_seed(1, 12345);
        let mut deck2 = Deck::with_seed(1, 54321);

        // Different seeds should produce different orders (with high probability)
        let cards1: Vec<_> = (0..10).filter_map(|_| deck1.draw()).collect();
        let cards2: Vec<_> = (0..10).filter_map(|_| deck2.draw()).collect();
        assert_ne!(cards1, cards2);
    }

    fn draw_all(deck: &mut Deck) -> Vec<Card> {
        std::iter::from_fn(|| deck.draw()).collect()
    }

    #[test]
    fn test_seeded_reshuffles_give_a_new_order_each_time() {
        let mut deck = Deck::with_seed(1, 12345);
        let mut orders = vec![draw_all(&mut deck)];
        for _ in 0..4 {
            deck.reshuffle();
            orders.push(draw_all(&mut deck));
        }
        for (index, order) in orders.iter().enumerate() {
            assert_eq!(order.len(), 52);
            for earlier in &orders[..index] {
                assert_ne!(
                    order, earlier,
                    "reshuffle {index} repeated an earlier order"
                );
            }
        }

        // The same seed gives the same orders again.
        let mut again = Deck::with_seed(1, 12345);
        assert_eq!(draw_all(&mut again), orders[0]);
        for order in &orders[1..] {
            again.reshuffle();
            assert_eq!(&draw_all(&mut again), order);
        }
    }

    #[test]
    fn test_seeded_first_shuffle_is_unchanged() {
        // Saved games and seeded demos keep the shoe they had before reshuffles
        // got their own seeds.
        let mut deck = Deck::with_seed(1, 12345);
        let mut expected: Vec<Card> = Suit::all()
            .into_iter()
            .flat_map(|suit| {
                Rank::all()
                    .into_iter()
                    .map(move |rank| Card::new(rank, suit))
            })
            .collect();
        expected.shuffle(&mut ChaCha8Rng::seed_from_u64(12345));
        assert_eq!(draw_all(&mut deck), expected);
    }

    #[test]
    fn test_seeded_reshuffles_survive_a_json_save() {
        let mut deck = Deck::with_seed(2, 77);
        deck.reshuffle();
        for _ in 0..30 {
            deck.draw();
        }
        let json = serde_json::to_string(&deck).unwrap();
        let mut saved: Deck = serde_json::from_str(&json).unwrap();
        assert_eq!(draw_all(&mut saved), draw_all(&mut deck));
        saved.reshuffle();
        deck.reshuffle();
        assert_eq!(draw_all(&mut saved), draw_all(&mut deck));
    }

    #[test]
    fn test_saves_from_before_the_seed_was_kept_still_load() {
        let mut value = serde_json::to_value(Deck::with_seed(1, 5)).unwrap();
        let fields = value.as_object_mut().unwrap();
        fields.remove("rng_seed");
        fields.remove("shuffles");
        let mut deck: Deck = serde_json::from_value(value).unwrap();
        assert_eq!(deck.remaining(), 52);
        deck.reshuffle();
        assert_eq!(deck.remaining(), 52);
    }
}
