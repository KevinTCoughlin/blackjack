//! Game state and action handling for blackjack.
//!
//! Implements the blackjack state machine with all standard actions.

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::card::{Card, Rank};
use crate::config::{GameConfig, SurrenderType};
use crate::deck::Deck;
use crate::hand::Hand;

/// Errors that can occur during game actions.
#[derive(Debug, Error)]
pub enum GameError {
    #[error("Invalid action '{action}' in phase '{phase}'")]
    InvalidAction { action: String, phase: String },

    #[error("Cannot split: {0}")]
    CannotSplit(String),

    #[error("Cannot double: {0}")]
    CannotDouble(String),

    #[error("Cannot surrender: {0}")]
    CannotSurrender(String),

    #[error("Deck exhausted")]
    DeckExhausted,

    #[error("Invalid game state: {0}")]
    InvalidState(String),
}

/// The current phase of the game.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data")]
pub enum GamePhase {
    /// Waiting to deal initial cards
    Betting,
    /// Offering insurance (dealer shows Ace)
    Insurance,
    /// Player's turn, with index of current hand
    PlayerTurn { hand_index: usize },
    /// Dealer reveals and plays
    DealerTurn,
    /// Round complete, outcomes determined. [`Action::Deal`] starts the next
    /// round from the same shoe.
    Finished,
}

impl std::fmt::Display for GamePhase {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            GamePhase::Betting => write!(f, "betting"),
            GamePhase::Insurance => write!(f, "insurance"),
            GamePhase::PlayerTurn { hand_index } => write!(f, "player_turn({})", hand_index),
            GamePhase::DealerTurn => write!(f, "dealer_turn"),
            GamePhase::Finished => write!(f, "finished"),
        }
    }
}

/// Player actions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "value")]
pub enum Action {
    /// Start a new hand (deal initial cards). Legal before the first round and
    /// after a round is settled; the shoe carries over between rounds and is
    /// reshuffled when it falls to the configured threshold.
    Deal,
    /// Take another card
    Hit,
    /// Stop taking cards
    Stand,
    /// Double the bet and take exactly one more card
    Double,
    /// Split a pair into two hands
    Split,
    /// Give up half the bet and end the hand
    Surrender,
    /// Accept (true) or decline (false) insurance
    Insurance(bool),
}

impl std::fmt::Display for Action {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Action::Deal => write!(f, "deal"),
            Action::Hit => write!(f, "hit"),
            Action::Stand => write!(f, "stand"),
            Action::Double => write!(f, "double"),
            Action::Split => write!(f, "split"),
            Action::Surrender => write!(f, "surrender"),
            Action::Insurance(accept) => {
                if *accept {
                    write!(f, "insurance(yes)")
                } else {
                    write!(f, "insurance(no)")
                }
            }
        }
    }
}

/// The outcome of a finished hand.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Outcome {
    /// Player wins (dealer busts or lower value)
    Win,
    /// Player loses (player busts or lower value)
    Lose,
    /// Tie (same value)
    Push,
    /// Player has natural blackjack
    Blackjack,
    /// Player busted
    Bust,
    /// Player surrendered
    Surrender,
}

impl Outcome {
    /// Returns the payout multiplier for this outcome.
    pub fn payout_multiplier(&self, config: &GameConfig) -> f32 {
        match self {
            Outcome::Win => 1.0,
            Outcome::Blackjack => config.blackjack_pays,
            Outcome::Push => 0.0,
            Outcome::Surrender => -0.5,
            Outcome::Lose | Outcome::Bust => -1.0,
        }
    }
}

/// Complete game state that can be serialized and restored.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GameState {
    pub phase: GamePhase,
    pub player_hands: Vec<Hand>,
    pub dealer_hand: Hand,
    pub deck: Deck,
    pub config: GameConfig,
    pub outcomes: Vec<HandOutcome>,
    pub insurance_bet: bool,
    pub dealer_has_blackjack: Option<bool>,
}

/// Outcome for a single hand.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HandOutcome {
    pub hand_index: usize,
    pub outcome: Outcome,
    pub payout: f32,
}

impl GameState {
    /// Creates a new game with the given configuration.
    pub fn new(config: GameConfig) -> Self {
        let deck = Deck::new(config.num_decks).with_reshuffle_threshold(config.reshuffle_threshold);
        GameState {
            phase: GamePhase::Betting,
            player_hands: Vec::new(),
            dealer_hand: Hand::new(),
            deck,
            config,
            outcomes: Vec::new(),
            insurance_bet: false,
            dealer_has_blackjack: None,
        }
    }

    /// Creates a new game with a seeded deck for reproducible results.
    pub fn with_seed(config: GameConfig, seed: u64) -> Self {
        let deck = Deck::with_seed(config.num_decks, seed)
            .with_reshuffle_threshold(config.reshuffle_threshold);
        GameState {
            phase: GamePhase::Betting,
            player_hands: Vec::new(),
            dealer_hand: Hand::new(),
            deck,
            config,
            outcomes: Vec::new(),
            insurance_bet: false,
            dealer_has_blackjack: None,
        }
    }

    /// Applies an action to the game state.
    pub fn apply(&mut self, action: Action) -> Result<(), GameError> {
        self.validate()?;

        // Under early surrender the dealer checks for blackjack only once the player
        // has passed on surrendering. Any other valid first choice comes after that
        // check, and a dealer blackjack ends the round before it is played.
        if matches!(self.phase, GamePhase::PlayerTurn { .. })
            && action != Action::Surrender
            && self.available_actions().contains(&action)
            && self.check_deferred_peek()
        {
            return Ok(());
        }

        match (&self.phase, &action) {
            (GamePhase::Betting | GamePhase::Finished, Action::Deal) => self.deal(),
            (GamePhase::Insurance, Action::Insurance(accept)) => self.handle_insurance(*accept),
            (GamePhase::PlayerTurn { hand_index }, Action::Hit) => self.hit(*hand_index),
            (GamePhase::PlayerTurn { hand_index }, Action::Stand) => self.stand(*hand_index),
            (GamePhase::PlayerTurn { hand_index }, Action::Double) => self.double(*hand_index),
            (GamePhase::PlayerTurn { hand_index }, Action::Split) => self.split(*hand_index),
            (GamePhase::PlayerTurn { hand_index }, Action::Surrender) => {
                self.surrender(*hand_index)
            }
            _ => Err(GameError::InvalidAction {
                action: action.to_string(),
                phase: self.phase.to_string(),
            }),
        }
    }

    /// Returns the list of valid actions in the current state.
    ///
    /// A settled round lists none, so a loop that plays until this is empty
    /// ends with the round. [`Action::Deal`] is still accepted then and deals
    /// the next round.
    pub fn available_actions(&self) -> Vec<Action> {
        if self.validate().is_err() {
            return vec![];
        }
        match &self.phase {
            GamePhase::Betting => vec![Action::Deal],

            GamePhase::Insurance => vec![Action::Insurance(true), Action::Insurance(false)],

            GamePhase::PlayerTurn { hand_index } => {
                let hand = &self.player_hands[*hand_index];
                let mut actions = vec![Action::Hit, Action::Stand];

                // Check if double is allowed
                if self.can_double(*hand_index) {
                    actions.push(Action::Double);
                }

                // Check if split is allowed
                if self.can_split(*hand_index) {
                    actions.push(Action::Split);
                }

                // Check if surrender is allowed
                if self.can_surrender(*hand_index) {
                    actions.push(Action::Surrender);
                }

                // Remove hit if hand has 21, or if it is a split ace that takes no hits
                if hand.value() == 21 || self.is_split_ace_without_hits(*hand_index) {
                    actions.retain(|a| !matches!(a, Action::Hit | Action::Double));
                }

                actions
            }

            GamePhase::DealerTurn | GamePhase::Finished => vec![],
        }
    }

    /// A hand split from aces that the rules do not let the player hit. It stays
    /// open only while it can be resplit.
    fn is_split_ace_without_hits(&self, hand_index: usize) -> bool {
        let hand = &self.player_hands[hand_index];
        !self.config.allow_hit_split_aces
            && (hand.is_split() || self.player_hands.len() > 1)
            && hand.cards().first().map(|card| card.rank) == Some(Rank::Ace)
    }

    /// Checks if the player can double on the given hand.
    fn can_double(&self, hand_index: usize) -> bool {
        if !self.config.allow_double || self.is_split_ace_without_hits(hand_index) {
            return false;
        }

        let hand = &self.player_hands[hand_index];

        // Can only double on first two cards, and never on 21
        if hand.len() != 2 || hand.value() == 21 {
            return false;
        }

        // Check if doubling after split is allowed
        if !self.config.allow_double_after_split && (hand.is_split() || self.player_hands.len() > 1)
        {
            return false;
        }

        // Check double rules
        self.config.double_on.allows(hand.value(), hand.is_soft())
    }

    /// Checks if the player can split the given hand.
    fn can_split(&self, hand_index: usize) -> bool {
        if !self.config.allow_split {
            return false;
        }

        let hand = &self.player_hands[hand_index];

        // Must be a pair
        if !hand.is_pair() {
            return false;
        }

        // Check max splits
        if self.player_hands.len() >= self.config.max_splits as usize {
            return false;
        }

        // Check if resplitting aces is allowed
        if (hand.is_split() || self.player_hands.len() > 1)
            && hand.cards()[0].rank == Rank::Ace
            && !self.config.allow_resplit_aces
        {
            return false;
        }

        true
    }

    /// Checks if the player can surrender the given hand.
    fn can_surrender(&self, hand_index: usize) -> bool {
        if !self.config.allow_surrender {
            return false;
        }

        if self.config.surrender_type == SurrenderType::None {
            return false;
        }

        let hand = &self.player_hands[hand_index];

        // Can only surrender on first two cards of the single initial hand
        hand_index == 0 && self.player_hands.len() == 1 && hand.len() == 2 && !hand.is_split()
    }

    /// Deals initial cards.
    fn deal(&mut self) -> Result<(), GameError> {
        // Reshuffle at the threshold, and whenever the shoe cannot deal a
        // round, as a save edited to a threshold of 0 would leave it.
        if self.deck.needs_reshuffle() || self.deck.remaining() < 4 {
            self.deck.reshuffle();
        }
        if self.deck.remaining() < 4 {
            return Err(GameError::DeckExhausted);
        }

        self.player_hands.clear();
        self.dealer_hand = Hand::new();
        self.outcomes.clear();
        self.insurance_bet = false;
        self.dealer_has_blackjack = None;

        // Create player hand
        let mut player_hand = Hand::new();

        // Deal: player, dealer, player, dealer
        // Draw all cards first to avoid borrow checker issues
        let player_card1 = self.draw_card()?;
        let dealer_card1 = self.draw_card()?;
        let player_card2 = self.draw_card()?;
        let dealer_card2 = self.draw_card()?;

        player_hand.add_card(player_card1);
        self.dealer_hand.add_card(dealer_card1);
        player_hand.add_card(player_card2);
        self.dealer_hand.add_card(dealer_card2);

        self.player_hands.push(player_hand);

        // Check for dealer ace (insurance opportunity)
        if self.config.allow_insurance && self.dealer_upcard().rank == Rank::Ace {
            self.phase = GamePhase::Insurance;
            return Ok(());
        }
        self.peek_unless_early_surrender()
    }

    /// Early surrender is offered before the dealer checks for blackjack.
    fn early_surrender(&self) -> bool {
        self.config.allow_surrender && self.config.surrender_type == SurrenderType::Early
    }

    /// Checks the hole card now, or under early surrender leaves the check until
    /// the player's first decision, then starts the player's turn.
    fn peek_unless_early_surrender(&mut self) -> Result<(), GameError> {
        if !self.early_surrender() {
            self.peek_for_blackjack();
            if self.dealer_has_blackjack == Some(true) {
                self.phase = GamePhase::Finished;
                self.calculate_outcomes();
                return Ok(());
            }
        }
        self.check_initial_blackjacks()
    }

    /// Makes the hole-card check that early surrender put off. Returns true when the
    /// dealer has blackjack and the round is over.
    fn check_deferred_peek(&mut self) -> bool {
        if !self.early_surrender() || self.dealer_has_blackjack.is_some() {
            return false;
        }
        self.peek_for_blackjack();
        if self.dealer_has_blackjack == Some(true) {
            self.phase = GamePhase::Finished;
            self.calculate_outcomes();
            return true;
        }
        false
    }

    /// Returns the dealer's visible card.
    pub fn dealer_upcard(&self) -> Card {
        self.dealer_hand.cards()[1]
    }

    /// Returns the dealer's hole card (face down card).
    pub fn dealer_hole_card(&self) -> Card {
        self.dealer_hand.cards()[0]
    }

    /// Handles insurance decision.
    fn handle_insurance(&mut self, accept: bool) -> Result<(), GameError> {
        self.insurance_bet = accept;
        self.peek_unless_early_surrender()
    }

    fn peek_for_blackjack(&mut self) {
        if self.config.dealer_peeks
            && matches!(
                self.dealer_upcard().rank,
                Rank::Ace | Rank::Ten | Rank::Jack | Rank::Queen | Rank::King
            )
        {
            self.dealer_has_blackjack = Some(self.dealer_hand.is_blackjack());
        }
    }

    /// Checks for initial blackjacks after dealing.
    fn check_initial_blackjacks(&mut self) -> Result<(), GameError> {
        // Check for player blackjack
        if self.player_hands[0].is_blackjack() {
            if self.dealer_has_blackjack.is_none() {
                // Record whether the dealer also holds blackjack (when dealer
                // peeking is off, or when early surrender deferred the peek)
                self.dealer_has_blackjack = Some(self.dealer_hand.is_blackjack());
            }
            self.phase = GamePhase::Finished;
            self.calculate_outcomes();
        } else {
            self.phase = GamePhase::PlayerTurn { hand_index: 0 };
        }

        Ok(())
    }

    /// Player hits (takes another card).
    fn hit(&mut self, hand_index: usize) -> Result<(), GameError> {
        // A hand on 21 can only stand. `available_actions` never offers a hit
        // there, but the stateless CLI applies whatever action it is given.
        if self.player_hands[hand_index].value() == 21 || self.is_split_ace_without_hits(hand_index)
        {
            return Err(GameError::InvalidAction {
                action: Action::Hit.to_string(),
                phase: self.phase.to_string(),
            });
        }

        let card = self.draw_card()?;
        self.player_hands[hand_index].add_card(card);

        let is_charlie = self.config.five_card_charlie
            && self.player_hands[hand_index].len() >= 5
            && !self.player_hands[hand_index].is_bust();

        if is_charlie || self.player_hands[hand_index].value() == 21 {
            self.player_hands[hand_index].set_standing();
        }

        if !self.player_hands[hand_index].is_active() {
            self.advance_to_next_hand(hand_index);
        }

        Ok(())
    }

    /// Player stands.
    fn stand(&mut self, hand_index: usize) -> Result<(), GameError> {
        self.player_hands[hand_index].set_standing();
        self.advance_to_next_hand(hand_index);
        Ok(())
    }

    /// Player doubles down.
    fn double(&mut self, hand_index: usize) -> Result<(), GameError> {
        if !self.can_double(hand_index) {
            return Err(GameError::CannotDouble(
                "Doubling not allowed in this situation".to_string(),
            ));
        }

        let card = self.draw_card()?;
        self.player_hands[hand_index].add_card(card);
        self.player_hands[hand_index].set_doubled();
        self.player_hands[hand_index].set_standing();

        self.advance_to_next_hand(hand_index);
        Ok(())
    }

    /// Player splits.
    fn split(&mut self, hand_index: usize) -> Result<(), GameError> {
        if !self.can_split(hand_index) {
            return Err(GameError::CannotSplit(
                "Splitting not allowed in this situation".to_string(),
            ));
        }
        if self.deck.remaining() < 2 && self.cards_left() < 2 {
            return Err(GameError::DeckExhausted);
        }

        // Take one card from the current hand
        let split_card = self.player_hands[hand_index]
            .take_first_card()
            .ok_or_else(|| GameError::CannotSplit("No card to split".to_string()))?;

        // Create new hand with the split card
        let new_hand = Hand::from_split(split_card);
        self.player_hands.insert(hand_index + 1, new_hand);

        // Deal one card to each hand. Each goes on the table before the next
        // draw, which may have to shuffle the discards back in.
        let card1 = self.draw_card()?;
        self.player_hands[hand_index].add_card(card1);
        let card2 = self.draw_card()?;
        self.player_hands[hand_index + 1].add_card(card2);
        self.player_hands[hand_index].set_split();

        // Split aces that take no hits stand at once, except a hand that drew
        // another ace and can still be resplit.
        if split_card.rank == Rank::Ace && !self.config.allow_hit_split_aces {
            for index in 0..self.player_hands.len() {
                if self.is_split_ace_without_hits(index)
                    && self.player_hands[index].is_active()
                    && !self.can_split(index)
                {
                    self.player_hands[index].set_standing();
                }
            }
            if !self.player_hands[hand_index].is_active() {
                self.advance_to_next_hand(hand_index);
            }
        }

        Ok(())
    }

    /// Player surrenders.
    fn surrender(&mut self, hand_index: usize) -> Result<(), GameError> {
        if !self.can_surrender(hand_index) {
            return Err(GameError::CannotSurrender(
                "Surrender not allowed in this situation".to_string(),
            ));
        }

        self.player_hands[hand_index].set_surrendered();
        self.player_hands[hand_index].set_standing();
        self.advance_to_next_hand(hand_index);
        Ok(())
    }

    /// Advances to the next hand or dealer turn.
    fn advance_to_next_hand(&mut self, current_index: usize) {
        // Find next active hand
        for i in (current_index + 1)..self.player_hands.len() {
            if self.player_hands[i].is_active() {
                self.phase = GamePhase::PlayerTurn { hand_index: i };
                return;
            }
        }

        // No more active hands - check if dealer needs to play
        let all_busted = self
            .player_hands
            .iter()
            .all(|h| h.is_bust() || h.is_surrendered());

        if all_busted {
            self.phase = GamePhase::Finished;
            self.calculate_outcomes();
        } else {
            self.phase = GamePhase::DealerTurn;
            self.play_dealer();
        }
    }

    /// Plays out the dealer's hand.
    fn play_dealer(&mut self) {
        // Dealer plays according to rules
        while self.dealer_should_hit() {
            if let Ok(card) = self.draw_card() {
                self.dealer_hand.add_card(card);
            } else {
                break;
            }
        }

        self.phase = GamePhase::Finished;
        self.calculate_outcomes();
    }

    /// Determines if dealer should hit.
    fn dealer_should_hit(&self) -> bool {
        let value = self.dealer_hand.value();
        if value < 17 {
            return true;
        }
        if value == 17 && self.dealer_hand.is_soft() && !self.config.dealer_stands_soft_17 {
            return true;
        }
        false
    }

    /// Calculates outcomes for all hands.
    fn calculate_outcomes(&mut self) {
        self.outcomes.clear();

        let dealer_value = self.dealer_hand.value();
        let dealer_bust = self.dealer_hand.is_bust();
        let dealer_blackjack = *self
            .dealer_has_blackjack
            .get_or_insert_with(|| self.dealer_hand.is_blackjack());

        let hand_count = self.player_hands.len();
        for (i, hand) in self.player_hands.iter_mut().enumerate() {
            // An initial blackjack can end the round before the player acts.
            if hand.is_active() {
                hand.set_standing();
            }

            let player_blackjack = hand_count == 1 && hand.is_blackjack();
            let outcome = if hand.is_surrendered() {
                // A late surrender counts only after the dealer's blackjack check. A
                // dealer that did not peek finds its blackjack now, and that takes the
                // whole bet. An early surrender came before any check.
                if dealer_blackjack && self.config.surrender_type != SurrenderType::Early {
                    Outcome::Lose
                } else {
                    Outcome::Surrender
                }
            } else if hand.is_bust() {
                Outcome::Bust
            } else if player_blackjack && !dealer_blackjack {
                Outcome::Blackjack
            } else if dealer_blackjack && !player_blackjack {
                Outcome::Lose
            } else if dealer_blackjack && player_blackjack {
                Outcome::Push
            } else if self.config.five_card_charlie && hand.len() >= 5 {
                // A dealer blackjack, checked above, still beats a charlie.
                Outcome::Win
            } else if dealer_bust {
                Outcome::Win
            } else {
                let player_value = hand.value();
                if player_value > dealer_value {
                    Outcome::Win
                } else if player_value < dealer_value {
                    Outcome::Lose
                } else {
                    Outcome::Push
                }
            };

            let mut payout = outcome.payout_multiplier(&self.config);

            // Double payout if doubled
            if hand.is_doubled() && outcome != Outcome::Push {
                payout *= 2.0;
            }

            self.outcomes.push(HandOutcome {
                hand_index: i,
                outcome,
                payout,
            });
        }

        // Handle insurance payout
        if self.insurance_bet {
            if let Some(outcome) = self.outcomes.first_mut() {
                outcome.payout += if dealer_blackjack {
                    self.config.insurance_pays / 2.0
                } else {
                    -0.5
                };
            }
        }
    }

    /// Checks that the phase fits the hands on the table, as a saved game
    /// must before an action is applied to it.
    pub fn validate(&self) -> Result<(), GameError> {
        match self.phase {
            GamePhase::Betting | GamePhase::Finished => Ok(()),
            GamePhase::Insurance => {
                if self.config.allow_insurance
                    && !self.insurance_bet
                    && self.player_hands.len() == 1
                    && self.player_hands[0].len() == 2
                    && self.player_hands[0].is_active()
                    && !self.player_hands[0].is_doubled()
                    && !self.player_hands[0].is_split()
                    && self.dealer_hand.len() == 2
                    && !self.dealer_hand.is_split()
                    && self.dealer_upcard().rank == Rank::Ace
                    && self.dealer_has_blackjack.is_none()
                {
                    Ok(())
                } else {
                    Err(GameError::InvalidState(
                        "insurance requires insurance enabled, no existing insurance bet, one unplayed two-card player hand, and an unpeeked non-split dealer Ace upcard".to_string(),
                    ))
                }
            }
            GamePhase::PlayerTurn { hand_index } => {
                let Some(hand) = self.player_hands.get(hand_index) else {
                    return Err(GameError::InvalidState(format!(
                        "player hand index {hand_index} is out of bounds"
                    )));
                };
                if self.dealer_hand.len() != 2 {
                    return Err(GameError::InvalidState(
                        "player turn requires exactly two dealer cards".to_string(),
                    ));
                }
                if self.dealer_hand.is_split() {
                    return Err(GameError::InvalidState(
                        "dealer hand cannot be split".to_string(),
                    ));
                }
                if self.dealer_has_blackjack == Some(true) {
                    return Err(GameError::InvalidState(
                        "player turn cannot continue after a confirmed dealer blackjack"
                            .to_string(),
                    ));
                }
                if self.dealer_has_blackjack == Some(false) && self.dealer_hand.is_blackjack() {
                    return Err(GameError::InvalidState(
                        "dealer_has_blackjack cannot be false when the dealer holds a blackjack"
                            .to_string(),
                    ));
                }
                if self.player_hands.len() == 1 && self.player_hands[0].is_blackjack() {
                    return Err(GameError::InvalidState(
                        "player turn cannot continue with a natural player blackjack".to_string(),
                    ));
                }
                if self.insurance_bet
                    && (!self.config.allow_insurance || self.dealer_upcard().rank != Rank::Ace)
                {
                    return Err(GameError::InvalidState(
                        "insurance bet requires insurance enabled and a dealer Ace upcard"
                            .to_string(),
                    ));
                }
                for (index, player_hand) in self.player_hands.iter().enumerate() {
                    if player_hand.len() < 2 {
                        return Err(GameError::InvalidState(format!(
                            "player hand {index} requires at least two cards"
                        )));
                    }
                    if player_hand.is_doubled() && player_hand.is_active() {
                        return Err(GameError::InvalidState(format!(
                            "player hand {index} is doubled and cannot remain active"
                        )));
                    }
                    if player_hand.is_surrendered() {
                        return Err(GameError::InvalidState(format!(
                            "player hand {index} is surrendered and cannot coexist with an active player turn"
                        )));
                    }
                }
                if !hand.is_active() || hand.is_doubled() {
                    return Err(GameError::InvalidState(format!(
                        "player hand {hand_index} is not active"
                    )));
                }
                Ok(())
            }
            GamePhase::DealerTurn => {
                if self.dealer_hand.len() < 2 {
                    return Err(GameError::InvalidState(
                        "dealer turn requires two dealer cards".to_string(),
                    ));
                }
                if self.dealer_hand.is_split() {
                    return Err(GameError::InvalidState(
                        "dealer hand cannot be split".to_string(),
                    ));
                }
                if self.dealer_has_blackjack == Some(false) && self.dealer_hand.is_blackjack() {
                    return Err(GameError::InvalidState(
                        "dealer_has_blackjack cannot be false when the dealer holds a blackjack"
                            .to_string(),
                    ));
                }
                Ok(())
            }
        }
    }

    /// Draws a card from the shoe. A shoe that runs out mid-round gets the
    /// discards shuffled back in, leaving the cards on the table out.
    fn draw_card(&mut self) -> Result<Card, GameError> {
        if self.deck.remaining() == 0 {
            let in_play = self.cards_in_play();
            self.deck.reshuffle_discards(&in_play);
        }
        self.deck.draw().ok_or(GameError::DeckExhausted)
    }

    /// The cards on the table: every player hand and the dealer's.
    fn cards_in_play(&self) -> Vec<Card> {
        self.player_hands
            .iter()
            .chain(std::iter::once(&self.dealer_hand))
            .flat_map(|hand| hand.cards().iter().copied())
            .collect()
    }

    /// Cards that can still be drawn this round: the shoe plus the discards.
    fn cards_left(&self) -> usize {
        self.deck.total().saturating_sub(self.cards_in_play().len())
    }

    /// Returns true if the game is finished.
    pub fn is_finished(&self) -> bool {
        matches!(self.phase, GamePhase::Finished)
    }

    /// Returns the current hand index if in player turn.
    pub fn current_hand_index(&self) -> Option<usize> {
        match &self.phase {
            GamePhase::PlayerTurn { hand_index } => Some(*hand_index),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::card::Suit;

    fn setup_game() -> GameState {
        GameState::with_seed(GameConfig::default(), 12345)
    }

    fn card(rank: Rank, suit: Suit) -> Card {
        Card::new(rank, suit)
    }

    #[test]
    fn test_new_game() {
        let game = setup_game();
        assert!(matches!(game.phase, GamePhase::Betting));
        assert!(game.player_hands.is_empty());
    }

    #[test]
    fn test_deal() {
        let mut game = setup_game();
        game.apply(Action::Deal).unwrap();

        assert_eq!(game.player_hands.len(), 1);
        assert_eq!(game.player_hands[0].len(), 2);
        assert_eq!(game.dealer_hand.len(), 2);
    }

    #[test]
    fn test_hit() {
        let mut game = setup_game();
        game.apply(Action::Deal).unwrap();

        // Skip insurance if offered
        if matches!(game.phase, GamePhase::Insurance) {
            game.apply(Action::Insurance(false)).unwrap();
        }

        if matches!(game.phase, GamePhase::PlayerTurn { .. }) {
            let initial_cards = game.player_hands[0].len();
            game.apply(Action::Hit).unwrap();
            assert!(game.player_hands[0].len() > initial_cards);
        }
    }

    #[test]
    fn test_stand() {
        let mut game = setup_game();
        game.apply(Action::Deal).unwrap();

        if matches!(game.phase, GamePhase::Insurance) {
            game.apply(Action::Insurance(false)).unwrap();
        }

        if matches!(game.phase, GamePhase::PlayerTurn { .. }) {
            game.apply(Action::Stand).unwrap();
            assert!(
                matches!(game.phase, GamePhase::DealerTurn)
                    || matches!(game.phase, GamePhase::Finished)
            );
        }
    }

    #[test]
    fn test_available_actions_betting() {
        let game = setup_game();
        let actions = game.available_actions();
        assert_eq!(actions, vec![Action::Deal]);
    }

    #[test]
    fn test_game_to_completion() {
        let mut game = setup_game();
        game.apply(Action::Deal).unwrap();

        // Play through the game
        while !game.is_finished() {
            let actions = game.available_actions();
            if actions.is_empty() {
                break;
            }

            // Take first available action (usually insurance no, then stand)
            let action = if actions.contains(&Action::Insurance(false)) {
                Action::Insurance(false)
            } else if actions.contains(&Action::Stand) {
                Action::Stand
            } else {
                actions[0].clone()
            };

            game.apply(action).unwrap();
        }

        assert!(game.is_finished());
        assert!(!game.outcomes.is_empty());
    }

    #[test]
    fn test_outcome_payout() {
        let config = GameConfig::default();
        assert_eq!(Outcome::Win.payout_multiplier(&config), 1.0);
        assert_eq!(Outcome::Blackjack.payout_multiplier(&config), 1.5);
        assert_eq!(Outcome::Push.payout_multiplier(&config), 0.0);
        assert_eq!(Outcome::Lose.payout_multiplier(&config), -1.0);
        assert_eq!(Outcome::Surrender.payout_multiplier(&config), -0.5);
    }

    #[test]
    fn test_dealer_peeks_for_blackjack_with_ten_upcard() {
        let seed = (0..100_000)
            .find(|seed| {
                let mut deck = Deck::with_seed(6, *seed);
                let player_card_1 = deck.draw().unwrap();
                let dealer_hole = deck.draw().unwrap();
                let player_card_2 = deck.draw().unwrap();
                let dealer_upcard = deck.draw().unwrap();

                let mut player = Hand::new();
                player.add_card(player_card_1);
                player.add_card(player_card_2);
                let mut dealer = Hand::new();
                dealer.add_card(dealer_hole);
                dealer.add_card(dealer_upcard);

                dealer_upcard.value() == 10 && dealer.is_blackjack() && !player.is_blackjack()
            })
            .expect("a suitable deterministic shuffle");

        let mut game = GameState::with_seed(GameConfig::default(), seed);
        game.apply(Action::Deal).unwrap();

        assert!(game.is_finished());
        assert_eq!(game.dealer_has_blackjack, Some(true));
        assert_eq!(game.outcomes[0].outcome, Outcome::Lose);
        assert!(!game.player_hands[0].is_active());
    }

    #[test]
    fn test_both_split_hands_are_marked_as_split() {
        let mut game = (0..100_000)
            .find_map(|seed| {
                let mut game = GameState::with_seed(GameConfig::default(), seed);
                game.apply(Action::Deal).unwrap();
                if matches!(game.phase, GamePhase::Insurance) {
                    game.apply(Action::Insurance(false)).unwrap();
                }
                game.available_actions()
                    .contains(&Action::Split)
                    .then_some(game)
            })
            .expect("a suitable deterministic shuffle");

        game.apply(Action::Split).unwrap();

        assert!(game.player_hands[0].is_split());
        assert!(game.player_hands[1].is_split());
    }

    #[test]
    fn test_hit_to_21_closes_hand() {
        let mut game = setup_game();
        game.deck
            .stack(&[Rank::Six, Rank::Ten, Rank::Five, Rank::Eight, Rank::Ten]);
        game.apply(Action::Deal).unwrap();
        game.apply(Action::Hit).unwrap();

        assert_eq!(game.player_hands[0].value(), 21);
        assert!(game.is_finished());
        assert!(!game.player_hands[0].is_active());
    }

    #[test]
    fn test_five_card_charlie_beats_higher_dealer_hand() {
        let config = GameConfig {
            five_card_charlie: true,
            ..GameConfig::default()
        };
        let mut game = GameState::with_seed(config, 1);

        let mut player = Hand::new();
        player.add_card(card(Rank::Two, Suit::Spades));
        player.add_card(card(Rank::Three, Suit::Hearts));
        player.add_card(card(Rank::Four, Suit::Diamonds));
        player.add_card(card(Rank::Five, Suit::Clubs));
        player.add_card(card(Rank::Two, Suit::Hearts));
        game.player_hands = vec![player];

        game.dealer_hand.add_card(card(Rank::Ten, Suit::Spades));
        game.dealer_hand.add_card(card(Rank::Eight, Suit::Hearts));
        game.calculate_outcomes();

        assert_eq!(game.outcomes[0].outcome, Outcome::Win);
        assert_eq!(game.outcomes[0].payout, 1.0);
    }

    #[test]
    fn test_insurance_is_included_in_net_payout() {
        let mut game = setup_game();
        let mut player = Hand::new();
        player.add_card(card(Rank::Ten, Suit::Spades));
        player.add_card(card(Rank::Nine, Suit::Hearts));
        game.player_hands = vec![player];
        game.dealer_hand.add_card(card(Rank::Ace, Suit::Clubs));
        game.dealer_hand.add_card(card(Rank::King, Suit::Diamonds));
        game.insurance_bet = true;
        game.dealer_has_blackjack = Some(true);

        game.calculate_outcomes();

        assert_eq!(game.outcomes[0].outcome, Outcome::Lose);
        assert_eq!(game.outcomes[0].payout, 0.0);
    }

    #[test]
    fn test_invalid_player_hand_index_returns_error() {
        let mut game = setup_game();
        game.phase = GamePhase::PlayerTurn { hand_index: 99 };

        let error = game.apply(Action::Hit).unwrap_err();

        assert!(matches!(error, GameError::InvalidState(_)));
        assert!(game.available_actions().is_empty());
    }

    #[test]
    fn test_failed_split_does_not_mutate_hands() {
        let mut game = setup_game();
        // A five-card shoe, all dealt: four cards on the table and a single
        // discard, one short of what a split draws.
        let table = [
            card(Rank::Eight, Suit::Spades),
            card(Rank::Eight, Suit::Hearts),
            card(Rank::Ten, Suit::Clubs),
            card(Rank::Seven, Suit::Diamonds),
            card(Rank::Two, Suit::Clubs),
        ];
        let mut deck = serde_json::to_value(&game.deck).unwrap();
        deck["cards"] = serde_json::to_value(table).unwrap();
        deck["dealt"] = serde_json::json!(5);
        game.deck = serde_json::from_value(deck).unwrap();

        let mut pair = Hand::new();
        pair.add_card(card(Rank::Eight, Suit::Spades));
        pair.add_card(card(Rank::Eight, Suit::Hearts));
        game.player_hands = vec![pair];
        game.dealer_hand.add_card(card(Rank::Ten, Suit::Clubs));
        game.dealer_hand.add_card(card(Rank::Seven, Suit::Diamonds));
        game.phase = GamePhase::PlayerTurn { hand_index: 0 };

        let error = game.apply(Action::Split).unwrap_err();

        assert!(matches!(error, GameError::DeckExhausted));
        assert_eq!(game.player_hands.len(), 1);
        assert_eq!(game.player_hands[0].len(), 2);
    }

    #[test]
    fn test_hand_on_21_rejects_hit_and_double() {
        // A split ten that drew an ace: 21 on two cards, but not a blackjack, so
        // the turn stays on it. `available_actions` offers only stand there; the
        // stateless CLI applies whatever action it is given.
        let mut game = setup_game();
        let mut twenty_one = Hand::from_split(card(Rank::Ten, Suit::Spades));
        twenty_one.add_card(card(Rank::Ace, Suit::Hearts));
        let mut other = Hand::from_split(card(Rank::Ten, Suit::Clubs));
        other.add_card(card(Rank::Six, Suit::Diamonds));
        game.player_hands = vec![twenty_one, other];
        game.dealer_hand.add_card(card(Rank::Ten, Suit::Hearts));
        game.dealer_hand.add_card(card(Rank::Seven, Suit::Clubs));
        game.phase = GamePhase::PlayerTurn { hand_index: 0 };
        assert!(!game.available_actions().contains(&Action::Hit));
        assert!(!game.available_actions().contains(&Action::Double));

        let hit = game.apply(Action::Hit).unwrap_err();
        let double = game.apply(Action::Double).unwrap_err();

        assert!(matches!(hit, GameError::InvalidAction { .. }));
        assert!(matches!(double, GameError::CannotDouble(_)));
        assert_eq!(game.player_hands[0].len(), 2);
        assert!(!game.player_hands[0].is_doubled());
        assert_eq!(game.phase, GamePhase::PlayerTurn { hand_index: 0 });

        game.apply(Action::Stand).unwrap();
        assert_eq!(game.phase, GamePhase::PlayerTurn { hand_index: 1 });
    }

    /// A seed whose first deal gives the dealer a blackjack, with an ace or a ten
    /// showing, and the player two cards that are not a blackjack.
    fn dealer_blackjack_seed(ace_showing: bool) -> u64 {
        (0..100_000)
            .find(|seed| {
                let mut deck = Deck::with_seed(6, *seed);
                let player_card_1 = deck.draw().unwrap();
                let dealer_hole = deck.draw().unwrap();
                let player_card_2 = deck.draw().unwrap();
                let dealer_upcard = deck.draw().unwrap();

                let mut player = Hand::new();
                player.add_card(player_card_1);
                player.add_card(player_card_2);
                let mut dealer = Hand::new();
                dealer.add_card(dealer_hole);
                dealer.add_card(dealer_upcard);

                (dealer_upcard.rank == Rank::Ace) == ace_showing
                    && dealer.is_blackjack()
                    && !player.is_blackjack()
            })
            .expect("a suitable deterministic shuffle")
    }

    fn surrender_rules(surrender_type: SurrenderType, dealer_peeks: bool) -> GameConfig {
        GameConfig {
            surrender_type,
            dealer_peeks,
            ..GameConfig::default()
        }
    }

    #[test]
    fn test_early_surrender_comes_before_the_dealer_checks_for_blackjack() {
        let rules = surrender_rules(SurrenderType::Early, true);
        let mut game = GameState::with_seed(rules, dealer_blackjack_seed(false));
        game.apply(Action::Deal).unwrap();

        assert_eq!(game.phase, GamePhase::PlayerTurn { hand_index: 0 });
        assert!(game.available_actions().contains(&Action::Surrender));

        game.apply(Action::Surrender).unwrap();

        assert!(game.is_finished());
        assert_eq!(game.outcomes[0].outcome, Outcome::Surrender);
        assert_eq!(game.outcomes[0].payout, -0.5);
    }

    #[test]
    fn test_early_surrender_declined_meets_the_dealer_blackjack() {
        let rules = surrender_rules(SurrenderType::Early, true);
        let mut game = GameState::with_seed(rules, dealer_blackjack_seed(false));
        game.apply(Action::Deal).unwrap();

        // Any other choice comes after the dealer's check, so the hit is never dealt.
        game.apply(Action::Hit).unwrap();

        assert!(game.is_finished());
        assert_eq!(game.dealer_has_blackjack, Some(true));
        assert_eq!(game.player_hands[0].len(), 2);
        assert_eq!(game.outcomes[0].outcome, Outcome::Lose);
        assert_eq!(game.outcomes[0].payout, -1.0);
    }

    #[test]
    fn test_early_surrender_against_an_ace_follows_the_insurance_offer() {
        let rules = surrender_rules(SurrenderType::Early, true);
        let mut game = GameState::with_seed(rules, dealer_blackjack_seed(true));
        game.apply(Action::Deal).unwrap();
        assert_eq!(game.phase, GamePhase::Insurance);

        game.apply(Action::Insurance(false)).unwrap();
        assert_eq!(game.phase, GamePhase::PlayerTurn { hand_index: 0 });
        game.apply(Action::Surrender).unwrap();

        assert_eq!(game.outcomes[0].outcome, Outcome::Surrender);
        assert_eq!(game.outcomes[0].payout, -0.5);
    }

    #[test]
    fn test_early_surrender_player_blackjack_records_dealer_blackjack() {
        // Under early surrender with dealer_peeks enabled, the initial peek is
        // deferred. When the player is dealt a natural blackjack and the round
        // settles immediately, dealer_has_blackjack must still be recorded.
        let rules = GameConfig {
            allow_insurance: false,
            ..surrender_rules(SurrenderType::Early, true)
        };

        let mut push_game = GameState::with_seed(rules.clone(), 1);
        push_game
            .deck
            .stack(&[Rank::Ace, Rank::Ace, Rank::King, Rank::Ten]);
        push_game.apply(Action::Deal).unwrap();
        assert!(push_game.is_finished());
        assert_eq!(push_game.outcomes[0].outcome, Outcome::Push);
        assert_eq!(push_game.dealer_has_blackjack, Some(true));

        let mut win_game = GameState::with_seed(rules, 1);
        win_game
            .deck
            .stack(&[Rank::Ace, Rank::Five, Rank::King, Rank::Ten]);
        win_game.apply(Action::Deal).unwrap();
        assert!(win_game.is_finished());
        assert_eq!(win_game.outcomes[0].outcome, Outcome::Blackjack);
        assert_eq!(win_game.dealer_has_blackjack, Some(false));
    }

    #[test]
    fn test_late_surrender_without_a_peek_loses_to_a_dealer_blackjack() {
        // With no hole-card check the dealer's blackjack is found at the end. A late
        // surrender only counts after that check, so against a blackjack it loses
        // the whole bet; an early one has already saved half.
        let seed = dealer_blackjack_seed(false);
        for (surrender_type, outcome, payout) in [
            (SurrenderType::Late, Outcome::Lose, -1.0),
            (SurrenderType::Early, Outcome::Surrender, -0.5),
        ] {
            let mut game = GameState::with_seed(surrender_rules(surrender_type, false), seed);
            game.apply(Action::Deal).unwrap();
            assert_eq!(game.phase, GamePhase::PlayerTurn { hand_index: 0 });

            game.apply(Action::Surrender).unwrap();

            assert_eq!(game.outcomes[0].outcome, outcome, "{surrender_type:?}");
            assert_eq!(game.outcomes[0].payout, payout, "{surrender_type:?}");
            assert_eq!(game.dealer_has_blackjack, Some(true), "{surrender_type:?}");
        }
    }

    #[test]
    fn test_calculate_outcomes_records_dealer_blackjack() {
        // Early surrender with insurance against a dealer blackjack: insurance
        // pays out because the dealer has blackjack, so dealer_has_blackjack must
        // be recorded on the finished state.
        let mut early = GameState::with_seed(surrender_rules(SurrenderType::Early, true), 1);
        early
            .deck
            .stack(&[Rank::Ten, Rank::King, Rank::Six, Rank::Ace]);
        early.apply(Action::Deal).unwrap();
        assert_eq!(early.phase, GamePhase::Insurance);
        early.apply(Action::Insurance(true)).unwrap();
        assert_eq!(early.phase, GamePhase::PlayerTurn { hand_index: 0 });
        early.apply(Action::Surrender).unwrap();
        assert!(early.is_finished());
        assert_eq!(early.outcomes[0].outcome, Outcome::Surrender);
        assert_eq!(early.outcomes[0].payout, 0.5);
        assert_eq!(early.dealer_has_blackjack, Some(true));

        // With dealer_peeks disabled, a round that resolves without a dealer
        // blackjack must still record Some(false).
        let mut no_peek = GameState::with_seed(surrender_rules(SurrenderType::Late, false), 1);
        no_peek
            .deck
            .stack(&[Rank::Ten, Rank::Seven, Rank::Eight, Rank::Ten]);
        no_peek.apply(Action::Deal).unwrap();
        no_peek.apply(Action::Stand).unwrap();
        assert!(no_peek.is_finished());
        assert_eq!(no_peek.outcomes[0].outcome, Outcome::Win);
        assert_eq!(no_peek.dealer_has_blackjack, Some(false));
    }

    /// A seed whose first deal gives the player a pair of aces and whose split
    /// then deals another ace to the first hand.
    fn ace_resplit_seed() -> u64 {
        (0..1_000_000)
            .find(|seed| {
                let mut deck = Deck::with_seed(6, *seed);
                let cards: Vec<Card> = (0..6).map(|_| deck.draw().unwrap()).collect();
                let (player_1, dealer_hole, player_2, dealer_up) =
                    (cards[0], cards[1], cards[2], cards[3]);
                let mut dealer = Hand::new();
                dealer.add_card(dealer_hole);
                dealer.add_card(dealer_up);
                player_1.rank == Rank::Ace
                    && player_2.rank == Rank::Ace
                    && dealer_up.rank != Rank::Ace
                    && !dealer.is_blackjack()
                    && cards[4].rank == Rank::Ace
                    && cards[5].rank != Rank::Ace
            })
            .expect("a suitable deterministic shuffle")
    }

    #[test]
    fn test_split_aces_that_draw_an_ace_can_be_resplit() {
        let config = GameConfig {
            allow_resplit_aces: true,
            allow_hit_split_aces: false,
            ..GameConfig::default()
        };
        let mut game = GameState::with_seed(config, ace_resplit_seed());
        game.apply(Action::Deal).unwrap();
        game.apply(Action::Split).unwrap();

        // The first hand drew another ace: it waits for a resplit, and split aces
        // still take no hits.
        assert_eq!(game.phase, GamePhase::PlayerTurn { hand_index: 0 });
        assert_eq!(game.available_actions(), vec![Action::Stand, Action::Split]);
        assert!(matches!(
            game.apply(Action::Hit),
            Err(GameError::InvalidAction { .. })
        ));
        assert!(matches!(
            game.apply(Action::Double),
            Err(GameError::CannotDouble(_))
        ));
        assert!(game.player_hands[1].is_standing());

        game.apply(Action::Split).unwrap();
        assert_eq!(game.player_hands.len(), 3);
        assert!(game
            .player_hands
            .iter()
            .all(|hand| hand.cards()[0].rank == Rank::Ace && hand.len() == 2));
    }

    #[test]
    fn test_split_aces_stand_without_resplit_rule() {
        let mut game = GameState::with_seed(GameConfig::default(), ace_resplit_seed());
        game.apply(Action::Deal).unwrap();
        game.apply(Action::Split).unwrap();

        assert!(game.is_finished());
        assert!(game.player_hands.iter().all(|hand| hand.len() == 2));
    }

    #[test]
    fn test_dealer_blackjack_beats_five_card_charlie_without_peek() {
        // Without a hole-card check the dealer's blackjack turns up after the
        // player has drawn five cards. A blackjack beats every hand but another
        // blackjack.
        let config = GameConfig {
            five_card_charlie: true,
            dealer_peeks: false,
            ..GameConfig::default()
        };
        let mut game = GameState::with_seed(config, 1);
        let mut player = Hand::new();
        for rank in [Rank::Two, Rank::Three, Rank::Four, Rank::Five, Rank::Two] {
            player.add_card(card(rank, Suit::Spades));
        }
        game.player_hands = vec![player];
        game.dealer_hand.add_card(card(Rank::King, Suit::Clubs));
        game.dealer_hand.add_card(card(Rank::Ace, Suit::Hearts));

        game.calculate_outcomes();

        assert_eq!(game.outcomes[0].outcome, Outcome::Lose);
        assert_eq!(game.outcomes[0].payout, -1.0);
    }

    #[test]
    fn test_shoe_uses_the_configured_reshuffle_threshold() {
        let config = GameConfig {
            num_decks: 1,
            reshuffle_threshold: 0.5,
            ..GameConfig::default()
        };
        for mut game in [
            GameState::new(config.clone()),
            GameState::with_seed(config, 7),
        ] {
            // 27 of 52 left is above a half; 26 is not.
            for _ in 0..25 {
                game.deck.draw();
            }
            assert!(!game.deck.needs_reshuffle());
            game.deck.draw();
            assert!(game.deck.needs_reshuffle());
        }
    }

    /// Stands, or declines insurance, until the round is settled.
    fn finish_round(game: &mut GameState) {
        while !game.is_finished() {
            let action = if matches!(game.phase, GamePhase::Insurance) {
                Action::Insurance(false)
            } else {
                Action::Stand
            };
            game.apply(action).unwrap();
        }
    }

    #[test]
    fn test_a_finished_round_deals_again_from_the_same_shoe() {
        let mut game = setup_game();
        game.apply(Action::Deal).unwrap();
        finish_round(&mut game);
        let remaining = game.deck.remaining();

        game.apply(Action::Deal).unwrap();

        // The next round comes from the same shoe, not a fresh one.
        assert_eq!(game.deck.remaining(), remaining - 4);
        assert_eq!(game.player_hands.len(), 1);
        assert_eq!(game.player_hands[0].len(), 2);
        assert_eq!(game.dealer_hand.len(), 2);
        if !game.is_finished() {
            assert!(game.outcomes.is_empty());
        }
        // A finished round still lists no actions, so loops that play until
        // `available_actions` is empty end with the round.
        finish_round(&mut game);
        assert!(game.available_actions().is_empty());
    }

    #[test]
    fn test_rounds_reshuffle_the_shoe_at_the_threshold() {
        let config = GameConfig {
            num_decks: 1,
            reshuffle_threshold: 0.25,
            ..GameConfig::default()
        };
        let mut game = GameState::with_seed(config, 99);
        let mut reshuffles = 0;
        for _ in 0..60 {
            let remaining = game.deck.remaining();
            game.apply(Action::Deal).unwrap();
            if remaining <= 13 {
                reshuffles += 1;
                assert_eq!(game.deck.remaining(), 52 - 4);
            } else {
                assert_eq!(game.deck.remaining(), remaining - 4);
            }
            finish_round(&mut game);
        }
        assert!(reshuffles >= 5, "only {reshuffles} reshuffles in 60 rounds");
    }

    #[test]
    fn test_a_shoe_too_short_for_a_round_reshuffles_at_the_deal() {
        // A save whose shoe threshold was edited to 0 deals down to the last
        // cards. With fewer than four left the deal reshuffles instead of
        // failing every round from then on.
        let mut game = GameState::with_seed(GameConfig::default(), 5);
        let mut deck = serde_json::to_value(&game.deck).unwrap();
        deck["reshuffle_threshold"] = serde_json::json!(0.0);
        deck["dealt"] = serde_json::json!(game.deck.total() - 2);
        game.deck = serde_json::from_value(deck).unwrap();
        assert!(!game.deck.needs_reshuffle());

        game.apply(Action::Deal).unwrap();

        assert_eq!(game.deck.remaining(), game.deck.total() - 4);
    }

    #[test]
    fn test_an_empty_shoe_mid_round_reshuffles_the_discards() {
        let config = GameConfig {
            num_decks: 1,
            allow_insurance: false,
            ..GameConfig::default()
        };
        let mut game = GameState::with_seed(config, 3);
        game.apply(Action::Deal).unwrap();
        finish_round(&mut game);
        loop {
            game.apply(Action::Deal).unwrap();
            if game.current_hand_index().is_some() && game.player_hands[0].value() < 21 {
                break;
            }
            finish_round(&mut game);
        }
        while game.deck.draw().is_some() {}

        // The player can still hit, and the dealer still plays to 17.
        game.apply(Action::Hit).unwrap();
        finish_round(&mut game);
        let in_play: usize =
            game.player_hands.iter().map(Hand::len).sum::<usize>() + game.dealer_hand.len();
        assert_eq!(game.deck.dealt_cards().len(), in_play);
        assert_eq!(game.deck.remaining() + in_play, 52);
        let live = game.player_hands.iter().any(|hand| !hand.is_bust());
        if live {
            assert!(game.dealer_hand.value() >= 17, "{:?}", game.dealer_hand);
        }
    }

    #[test]
    fn test_validate_and_available_actions_reject_inactive_or_short_player_hands() {
        // A damaged save whose active PlayerTurn hand is already busted, standing,
        // surrendered, doubled, or missing cards must be rejected by validate(),
        // offer no available actions, and never allow mutating actions like Hit.
        let make_state = |hand: Hand| {
            let mut game = setup_game();
            game.player_hands = vec![hand];
            game.dealer_hand.add_card(card(Rank::Nine, Suit::Hearts));
            game.dealer_hand.add_card(card(Rank::Ten, Suit::Clubs));
            game.phase = GamePhase::PlayerTurn { hand_index: 0 };
            game
        };

        let mut busted = Hand::new();
        busted.add_card(card(Rank::Ten, Suit::Spades));
        busted.add_card(card(Rank::Ten, Suit::Hearts));
        busted.add_card(card(Rank::Five, Suit::Diamonds));

        let mut standing = Hand::new();
        standing.add_card(card(Rank::Ten, Suit::Spades));
        standing.add_card(card(Rank::Six, Suit::Hearts));
        standing.set_standing();

        let mut surrendered = Hand::new();
        surrendered.add_card(card(Rank::Ten, Suit::Spades));
        surrendered.add_card(card(Rank::Six, Suit::Hearts));
        surrendered.set_surrendered();

        let mut doubled = Hand::new();
        doubled.add_card(card(Rank::Five, Suit::Spades));
        doubled.add_card(card(Rank::Six, Suit::Hearts));
        doubled.set_doubled();

        let mut one_card = Hand::new();
        one_card.add_card(card(Rank::Ten, Suit::Spades));

        for (label, hand) in [
            ("busted", busted),
            ("standing", standing),
            ("surrendered", surrendered),
            ("doubled", doubled),
            ("one_card", one_card),
        ] {
            let mut game = make_state(hand);
            let cards_before = game.player_hands[0].len();
            assert!(
                matches!(game.validate(), Err(GameError::InvalidState(_))),
                "{label}: validate() should reject inactive/short PlayerTurn hand"
            );
            assert!(
                game.available_actions().is_empty(),
                "{label}: available_actions() should be empty"
            );
            assert!(
                matches!(game.apply(Action::Hit), Err(GameError::InvalidState(_))),
                "{label}: apply(Hit) should fail with InvalidState"
            );
            assert_eq!(
                game.player_hands[0].len(),
                cards_before,
                "{label}: rejected Hit must not mutate the hand"
            );
        }
    }

    #[test]
    fn test_insurance_cannot_be_decided_twice() {
        let mut game = setup_game();
        game.deck
            .stack(&[Rank::Ten, Rank::Five, Rank::Six, Rank::Ace]);
        game.apply(Action::Deal).unwrap();
        assert_eq!(game.phase, GamePhase::Insurance);
        game.insurance_bet = true;

        assert!(matches!(
            game.apply(Action::Insurance(false)),
            Err(GameError::InvalidState(_))
        ));
        assert!(game.insurance_bet);
        assert!(game.available_actions().is_empty());
    }

    #[test]
    fn test_validate_and_available_actions_reject_invalid_insurance_state() {
        // Insurance is only valid when enabled, the player has two cards, and
        // the dealer's upcard is an Ace.
        let mut non_ace_upcard = setup_game();
        let mut player = Hand::new();
        player.add_card(card(Rank::Ten, Suit::Spades));
        player.add_card(card(Rank::Seven, Suit::Hearts));
        non_ace_upcard.player_hands = vec![player.clone()];
        non_ace_upcard
            .dealer_hand
            .add_card(card(Rank::Ace, Suit::Clubs));
        non_ace_upcard
            .dealer_hand
            .add_card(card(Rank::Six, Suit::Diamonds));
        non_ace_upcard.phase = GamePhase::Insurance;

        assert!(matches!(
            non_ace_upcard.validate(),
            Err(GameError::InvalidState(_))
        ));
        assert!(non_ace_upcard.available_actions().is_empty());
        assert!(matches!(
            non_ace_upcard.apply(Action::Insurance(true)),
            Err(GameError::InvalidState(_))
        ));

        let mut disabled = GameState::with_seed(
            GameConfig {
                allow_insurance: false,
                ..GameConfig::default()
            },
            1,
        );
        disabled.player_hands = vec![player];
        disabled.dealer_hand.add_card(card(Rank::Ten, Suit::Clubs));
        disabled
            .dealer_hand
            .add_card(card(Rank::Ace, Suit::Diamonds));
        disabled.phase = GamePhase::Insurance;

        assert!(matches!(
            disabled.validate(),
            Err(GameError::InvalidState(_))
        ));
        assert!(disabled.available_actions().is_empty());
        assert!(matches!(
            disabled.apply(Action::Insurance(false)),
            Err(GameError::InvalidState(_))
        ));
    }

    #[test]
    fn test_validate_rejects_insurance_with_played_or_split_player_hand() {
        // An Insurance save whose player hand is already standing, surrendered,
        // doubled, or split would otherwise pass validate() and transition via
        // Insurance(false) into an invalid, permanently stuck PlayerTurn.
        let make_insurance = |hand: Hand| {
            let mut game = setup_game();
            game.player_hands = vec![hand];
            game.dealer_hand.add_card(card(Rank::Five, Suit::Clubs));
            game.dealer_hand.add_card(card(Rank::Ace, Suit::Diamonds));
            game.phase = GamePhase::Insurance;
            game
        };

        let mut standing = Hand::new();
        standing.add_card(card(Rank::Ten, Suit::Spades));
        standing.add_card(card(Rank::Six, Suit::Hearts));
        standing.set_standing();

        let mut surrendered = Hand::new();
        surrendered.add_card(card(Rank::Ten, Suit::Spades));
        surrendered.add_card(card(Rank::Six, Suit::Hearts));
        surrendered.set_surrendered();

        let mut doubled = Hand::new();
        doubled.add_card(card(Rank::Five, Suit::Spades));
        doubled.add_card(card(Rank::Six, Suit::Hearts));
        doubled.set_doubled();

        let mut split = Hand::from_split(card(Rank::Ten, Suit::Spades));
        split.add_card(card(Rank::Six, Suit::Hearts));

        for (label, hand) in [
            ("standing", standing),
            ("surrendered", surrendered),
            ("doubled", doubled),
            ("split", split),
        ] {
            let mut game = make_insurance(hand);
            assert!(
                matches!(game.validate(), Err(GameError::InvalidState(_))),
                "{label}: validate() should reject Insurance with non-initial player hand"
            );
            assert!(
                game.available_actions().is_empty(),
                "{label}: available_actions() should be empty"
            );
            assert!(
                matches!(
                    game.apply(Action::Insurance(false)),
                    Err(GameError::InvalidState(_))
                ),
                "{label}: apply(Insurance(false)) should fail with InvalidState"
            );
        }

        // Insurance cannot be offered after dealer_has_blackjack is already decided.
        let mut already_peeked = setup_game();
        let mut player = Hand::new();
        player.add_card(card(Rank::Ten, Suit::Spades));
        player.add_card(card(Rank::Six, Suit::Hearts));
        already_peeked.player_hands = vec![player];
        already_peeked
            .dealer_hand
            .add_card(card(Rank::Five, Suit::Clubs));
        already_peeked
            .dealer_hand
            .add_card(card(Rank::Ace, Suit::Diamonds));
        already_peeked.dealer_has_blackjack = Some(false);
        already_peeked.phase = GamePhase::Insurance;
        assert!(matches!(
            already_peeked.validate(),
            Err(GameError::InvalidState(_))
        ));
    }

    #[test]
    fn test_validate_rejects_invalid_subsequent_hands_and_known_dealer_blackjack() {
        // If a queued split hand has fewer than two cards or is doubled without
        // standing, standing on hand 0 would advance into an invalid, stuck turn.
        let make_two_hand_game = |second_hand: Hand| {
            let mut game = setup_game();
            let mut first = Hand::from_split(card(Rank::Eight, Suit::Spades));
            first.add_card(card(Rank::Ten, Suit::Hearts));
            game.player_hands = vec![first, second_hand];
            game.dealer_hand.add_card(card(Rank::Nine, Suit::Clubs));
            game.dealer_hand.add_card(card(Rank::Seven, Suit::Diamonds));
            game.phase = GamePhase::PlayerTurn { hand_index: 0 };
            game
        };

        let short_second = Hand::from_split(card(Rank::Eight, Suit::Clubs));
        let mut doubled_active_second = Hand::from_split(card(Rank::Eight, Suit::Clubs));
        doubled_active_second.add_card(card(Rank::Three, Suit::Diamonds));
        doubled_active_second.set_doubled();

        for (label, second) in [
            ("short_second", short_second),
            ("doubled_active_second", doubled_active_second),
        ] {
            let mut game = make_two_hand_game(second);
            assert!(
                matches!(game.validate(), Err(GameError::InvalidState(_))),
                "{label}: validate() should reject malformed subsequent player hand"
            );
            assert!(
                game.available_actions().is_empty(),
                "{label}: available_actions() should be empty"
            );
            assert!(
                matches!(game.apply(Action::Stand), Err(GameError::InvalidState(_))),
                "{label}: apply(Stand) should fail with InvalidState"
            );
        }

        // PlayerTurn is never valid once a dealer blackjack has already been confirmed.
        let mut known_bj = setup_game();
        let mut player = Hand::new();
        player.add_card(card(Rank::Ten, Suit::Spades));
        player.add_card(card(Rank::Six, Suit::Hearts));
        known_bj.player_hands = vec![player];
        known_bj.dealer_hand.add_card(card(Rank::King, Suit::Clubs));
        known_bj
            .dealer_hand
            .add_card(card(Rank::Ace, Suit::Diamonds));
        known_bj.dealer_has_blackjack = Some(true);
        known_bj.phase = GamePhase::PlayerTurn { hand_index: 0 };
        assert!(matches!(
            known_bj.validate(),
            Err(GameError::InvalidState(_))
        ));
        assert!(known_bj.available_actions().is_empty());
        assert!(matches!(
            known_bj.apply(Action::Stand),
            Err(GameError::InvalidState(_))
        ));
    }

    #[test]
    fn test_double_after_split_with_missing_split_flag() {
        let mut game = setup_game();
        game.config.allow_double_after_split = false;
        let mut first = Hand::new();
        first.add_card(card(Rank::Five, Suit::Spades));
        first.add_card(card(Rank::Six, Suit::Hearts));
        let mut second = Hand::from_split(card(Rank::Five, Suit::Clubs));
        second.add_card(card(Rank::Seven, Suit::Diamonds));
        game.player_hands = vec![first, second];
        game.dealer_hand.add_card(card(Rank::Nine, Suit::Clubs));
        game.dealer_hand.add_card(card(Rank::Ten, Suit::Diamonds));
        game.phase = GamePhase::PlayerTurn { hand_index: 0 };

        assert!(!game.available_actions().contains(&Action::Double));
        assert!(matches!(
            game.apply(Action::Double),
            Err(GameError::CannotDouble(_))
        ));
    }

    #[test]
    fn test_surrender_rejected_when_multiple_player_hands_exist() {
        // Surrender is only allowed on the single initial unsplit hand.
        // A save with multiple player hands must not allow surrendering hand 0
        // even if its split flag is false.
        let mut game = setup_game();
        let mut first = Hand::new();
        first.add_card(card(Rank::Ten, Suit::Spades));
        first.add_card(card(Rank::Six, Suit::Hearts));
        let mut second = Hand::from_split(card(Rank::Ten, Suit::Clubs));
        second.add_card(card(Rank::Seven, Suit::Diamonds));
        game.player_hands = vec![first, second];
        game.dealer_hand.add_card(card(Rank::Nine, Suit::Clubs));
        game.dealer_hand.add_card(card(Rank::Ten, Suit::Diamonds));
        game.phase = GamePhase::PlayerTurn { hand_index: 0 };

        assert!(!game.available_actions().contains(&Action::Surrender));
        assert!(matches!(
            game.apply(Action::Surrender),
            Err(GameError::CannotSurrender(_))
        ));
        assert!(!game.player_hands[0].is_surrendered());
        assert!(game.player_hands[0].is_active());
        assert_eq!(game.phase, GamePhase::PlayerTurn { hand_index: 0 });
    }

    #[test]
    fn test_split_ace_rules_apply_when_missing_split_flag() {
        // A saved multi-hand game whose first Ace hand lacks its split flag
        // must still enforce allow_hit_split_aces and allow_resplit_aces.
        let mut game = setup_game();
        game.config.allow_hit_split_aces = false;
        game.config.allow_resplit_aces = false;
        let mut first = Hand::new();
        first.add_card(card(Rank::Ace, Suit::Spades));
        first.add_card(card(Rank::Ace, Suit::Hearts));
        let mut second = Hand::from_split(card(Rank::Five, Suit::Clubs));
        second.add_card(card(Rank::Seven, Suit::Diamonds));
        game.player_hands = vec![first, second];
        game.dealer_hand.add_card(card(Rank::Nine, Suit::Clubs));
        game.dealer_hand.add_card(card(Rank::Ten, Suit::Diamonds));
        game.phase = GamePhase::PlayerTurn { hand_index: 0 };

        assert_eq!(game.available_actions(), vec![Action::Stand]);
        assert!(matches!(
            game.apply(Action::Hit),
            Err(GameError::InvalidAction { .. })
        ));
        assert!(matches!(
            game.apply(Action::Double),
            Err(GameError::CannotDouble(_))
        ));
        assert!(matches!(
            game.apply(Action::Split),
            Err(GameError::CannotSplit(_))
        ));
    }

    #[test]
    fn test_multi_hand_21_without_split_flag_is_not_blackjack() {
        // A saved multi-hand game whose two-card 21 hand lacks its split flag
        // must settle as a regular 21, never as a natural blackjack.
        let mut vs_seventeen = setup_game();
        let mut first = Hand::new();
        first.add_card(card(Rank::Ace, Suit::Spades));
        first.add_card(card(Rank::King, Suit::Hearts));
        let mut second = Hand::from_split(card(Rank::Ace, Suit::Clubs));
        second.add_card(card(Rank::Six, Suit::Diamonds));
        vs_seventeen.player_hands = vec![first, second];
        vs_seventeen
            .dealer_hand
            .add_card(card(Rank::Ten, Suit::Clubs));
        vs_seventeen
            .dealer_hand
            .add_card(card(Rank::Seven, Suit::Diamonds));
        vs_seventeen.calculate_outcomes();

        assert_eq!(vs_seventeen.outcomes[0].outcome, Outcome::Win);
        assert_eq!(vs_seventeen.outcomes[0].payout, 1.0);

        let mut vs_dealer_bj = setup_game();
        let mut first = Hand::new();
        first.add_card(card(Rank::Ace, Suit::Spades));
        first.add_card(card(Rank::King, Suit::Hearts));
        let mut second = Hand::from_split(card(Rank::Ace, Suit::Clubs));
        second.add_card(card(Rank::Six, Suit::Diamonds));
        vs_dealer_bj.player_hands = vec![first, second];
        vs_dealer_bj
            .dealer_hand
            .add_card(card(Rank::Ace, Suit::Diamonds));
        vs_dealer_bj
            .dealer_hand
            .add_card(card(Rank::Queen, Suit::Clubs));
        vs_dealer_bj.calculate_outcomes();

        assert_eq!(vs_dealer_bj.outcomes[0].outcome, Outcome::Lose);
        assert_eq!(vs_dealer_bj.outcomes[0].payout, -1.0);
    }

    #[test]
    fn test_validate_rejects_surrendered_hand_during_player_turn() {
        // Surrender is only allowed on the single initial hand and ends the
        // round immediately. A saved PlayerTurn state with a surrendered
        // non-active split hand must be rejected instead of settling as a
        // surrender payout.
        let mut game = setup_game();
        let mut first = Hand::from_split(card(Rank::Eight, Suit::Spades));
        first.add_card(card(Rank::Ten, Suit::Hearts));
        let mut second = Hand::from_split(card(Rank::Eight, Suit::Clubs));
        second.add_card(card(Rank::Six, Suit::Diamonds));
        second.set_surrendered();
        second.set_standing();
        game.player_hands = vec![first, second];
        game.dealer_hand.add_card(card(Rank::Nine, Suit::Clubs));
        game.dealer_hand.add_card(card(Rank::Seven, Suit::Diamonds));
        game.phase = GamePhase::PlayerTurn { hand_index: 0 };

        assert!(matches!(game.validate(), Err(GameError::InvalidState(_))));
        assert!(game.available_actions().is_empty());
        assert!(matches!(
            game.apply(Action::Stand),
            Err(GameError::InvalidState(_))
        ));
    }

    #[test]
    fn test_validate_rejects_impossible_insurance_bet_during_player_turn() {
        // An insurance bet can only exist when insurance is enabled and the
        // dealer's upcard is an Ace. A saved PlayerTurn state violating either
        // rule must be rejected rather than applying a bogus insurance payout.
        let make_game = |allow_insurance: bool, upcard: Rank| {
            let mut game = setup_game();
            game.config.allow_insurance = allow_insurance;
            let mut player = Hand::new();
            player.add_card(card(Rank::Ten, Suit::Spades));
            player.add_card(card(Rank::Nine, Suit::Hearts));
            game.player_hands = vec![player];
            game.dealer_hand.add_card(card(Rank::Seven, Suit::Clubs));
            game.dealer_hand.add_card(card(upcard, Suit::Diamonds));
            game.insurance_bet = true;
            game.phase = GamePhase::PlayerTurn { hand_index: 0 };
            game
        };

        for (label, game) in [
            ("insurance_disabled", make_game(false, Rank::Ace)),
            ("non_ace_upcard", make_game(true, Rank::Ten)),
        ] {
            let mut game = game;
            assert!(
                matches!(game.validate(), Err(GameError::InvalidState(_))),
                "{label}: validate() should reject impossible insurance_bet"
            );
            assert!(
                game.available_actions().is_empty(),
                "{label}: available_actions() should be empty"
            );
            assert!(
                matches!(game.apply(Action::Stand), Err(GameError::InvalidState(_))),
                "{label}: apply(Stand) should fail with InvalidState"
            );
        }

        // Valid insurance bet (enabled + Ace upcard) remains accepted.
        let valid = make_game(true, Rank::Ace);
        assert!(valid.validate().is_ok());
    }

    #[test]
    fn test_validate_rejects_natural_blackjack_during_player_turn() {
        // A single-hand natural blackjack settles immediately on deal and must
        // never remain in PlayerTurn (where surrender would be offered).
        let mut game = setup_game();
        let mut blackjack = Hand::new();
        blackjack.add_card(card(Rank::Ace, Suit::Spades));
        blackjack.add_card(card(Rank::King, Suit::Hearts));
        game.player_hands = vec![blackjack];
        game.dealer_hand.add_card(card(Rank::Nine, Suit::Clubs));
        game.dealer_hand.add_card(card(Rank::Ten, Suit::Diamonds));
        game.phase = GamePhase::PlayerTurn { hand_index: 0 };

        assert!(matches!(game.validate(), Err(GameError::InvalidState(_))));
        assert!(game.available_actions().is_empty());
        assert!(matches!(
            game.apply(Action::Surrender),
            Err(GameError::InvalidState(_))
        ));
        assert!(matches!(
            game.apply(Action::Stand),
            Err(GameError::InvalidState(_))
        ));

        // A multi-hand two-card 21 without its split flag is not a natural
        // blackjack and remains playable.
        let mut multi_hand = setup_game();
        let mut first = Hand::new();
        first.add_card(card(Rank::Ace, Suit::Spades));
        first.add_card(card(Rank::King, Suit::Hearts));
        let mut second = Hand::from_split(card(Rank::Ace, Suit::Clubs));
        second.add_card(card(Rank::Six, Suit::Diamonds));
        multi_hand.player_hands = vec![first, second];
        multi_hand
            .dealer_hand
            .add_card(card(Rank::Nine, Suit::Clubs));
        multi_hand
            .dealer_hand
            .add_card(card(Rank::Ten, Suit::Diamonds));
        multi_hand.phase = GamePhase::PlayerTurn { hand_index: 0 };
        assert!(multi_hand.validate().is_ok());
        assert_eq!(multi_hand.available_actions(), vec![Action::Stand]);
    }

    #[test]
    fn test_validate_rejects_contradictory_dealer_blackjack_flag() {
        // A saved PlayerTurn or DealerTurn state with dealer_has_blackjack = Some(false)
        // when the dealer actually holds a blackjack contradicts the cards on the table
        // and would corrupt settlement (e.g. losing accepted insurance bets or letting a
        // five-card charlie beat a dealer blackjack).
        let make_state = |phase: GamePhase, hole: Rank| {
            let mut game = setup_game();
            game.config.allow_insurance = true;
            game.config.five_card_charlie = true;
            let mut player = Hand::new();
            player.add_card(card(Rank::Ten, Suit::Spades));
            player.add_card(card(Rank::Nine, Suit::Hearts));
            game.player_hands = vec![player];
            game.dealer_hand.add_card(card(hole, Suit::Clubs));
            game.dealer_hand.add_card(card(Rank::Ace, Suit::Diamonds));
            game.insurance_bet = true;
            game.dealer_has_blackjack = Some(false);
            game.phase = phase;
            game
        };

        let mut player_turn = make_state(GamePhase::PlayerTurn { hand_index: 0 }, Rank::King);
        assert!(matches!(
            player_turn.validate(),
            Err(GameError::InvalidState(_))
        ));
        assert!(player_turn.available_actions().is_empty());
        assert!(matches!(
            player_turn.apply(Action::Stand),
            Err(GameError::InvalidState(_))
        ));

        let dealer_turn = make_state(GamePhase::DealerTurn, Rank::King);
        assert!(matches!(
            dealer_turn.validate(),
            Err(GameError::InvalidState(_))
        ));

        // When the dealer does not hold a blackjack, Some(false) remains valid.
        let valid = make_state(GamePhase::PlayerTurn { hand_index: 0 }, Rank::Nine);
        assert!(valid.validate().is_ok());
    }

    #[test]
    fn test_validate_rejects_split_dealer_hand() {
        // A dealer hand can never be split. Because Hand::is_blackjack() returns
        // false when is_split is true, a saved game with dealer_hand.is_split = true
        // would bypass blackjack detection during Insurance peek, validation, and
        // outcome settlement.
        let make_state = |phase: GamePhase| {
            let mut game = setup_game();
            game.config.allow_insurance = true;
            let mut player = Hand::new();
            player.add_card(card(Rank::Ten, Suit::Spades));
            player.add_card(card(Rank::Nine, Suit::Hearts));
            game.player_hands = vec![player];
            game.dealer_hand = Hand::from_split(card(Rank::King, Suit::Clubs));
            game.dealer_hand.add_card(card(Rank::Ace, Suit::Diamonds));
            game.phase = phase;
            game
        };

        let mut insurance = make_state(GamePhase::Insurance);
        assert!(matches!(
            insurance.validate(),
            Err(GameError::InvalidState(_))
        ));
        assert!(insurance.available_actions().is_empty());
        assert!(matches!(
            insurance.apply(Action::Insurance(true)),
            Err(GameError::InvalidState(_))
        ));

        let mut player_turn = make_state(GamePhase::PlayerTurn { hand_index: 0 });
        player_turn.dealer_has_blackjack = Some(false);
        assert!(matches!(
            player_turn.validate(),
            Err(GameError::InvalidState(_))
        ));
        assert!(player_turn.available_actions().is_empty());
        assert!(matches!(
            player_turn.apply(Action::Stand),
            Err(GameError::InvalidState(_))
        ));

        let dealer_turn = make_state(GamePhase::DealerTurn);
        assert!(matches!(
            dealer_turn.validate(),
            Err(GameError::InvalidState(_))
        ));
    }

    #[test]
    fn test_validate_rejects_extra_dealer_cards_during_player_turn() {
        // The dealer only ever holds two cards during PlayerTurn. A saved state
        // with three or more dealer cards (e.g., an already-busted dealer hand)
        // must be rejected instead of allowing player actions and settling
        // against cards drawn before the dealer's turn.
        let mut game = setup_game();
        let mut player = Hand::new();
        player.add_card(card(Rank::Ten, Suit::Spades));
        player.add_card(card(Rank::Six, Suit::Hearts));
        game.player_hands = vec![player];
        game.dealer_hand.add_card(card(Rank::Ten, Suit::Clubs));
        game.dealer_hand.add_card(card(Rank::Ten, Suit::Diamonds));
        game.dealer_hand.add_card(card(Rank::Five, Suit::Hearts));
        game.phase = GamePhase::PlayerTurn { hand_index: 0 };

        assert!(matches!(game.validate(), Err(GameError::InvalidState(_))));
        assert!(game.available_actions().is_empty());
        assert!(matches!(
            game.apply(Action::Stand),
            Err(GameError::InvalidState(_))
        ));
    }
}
