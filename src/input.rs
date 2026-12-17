//! What a line typed at `bj play` asks for.

use crate::game::Action;

/// A command typed during a round of `bj play`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlayCommand {
    /// Play this action.
    Act(Action),
    /// Show what basic strategy would play.
    Hint,
    /// Leave the game.
    Quit,
    /// Not a command.
    Unknown,
}

/// The controls `bj play` lists, and the reply to an unknown command.
pub const PLAY_CONTROLS: &str =
    "h=hit, s=stand, d=double, p=split, u=surrender, y/n=insurance, ?=hint, q=quit";

/// Reads one line of `bj play` input, given the actions the round offers.
/// Case and surrounding space are ignored. `y` and `n` answer the insurance
/// offer, so they mean something only while it is open.
pub fn parse_play_command(line: &str, actions: &[Action]) -> PlayCommand {
    let insurance = actions.contains(&Action::Insurance(true));
    match line.trim().to_lowercase().as_str() {
        "h" | "hit" => PlayCommand::Act(Action::Hit),
        "s" | "stand" => PlayCommand::Act(Action::Stand),
        "d" | "double" => PlayCommand::Act(Action::Double),
        "p" | "split" => PlayCommand::Act(Action::Split),
        "u" | "surrender" => PlayCommand::Act(Action::Surrender),
        "y" | "yes" if insurance => PlayCommand::Act(Action::Insurance(true)),
        "n" | "no" if insurance => PlayCommand::Act(Action::Insurance(false)),
        "?" | "hint" => PlayCommand::Hint,
        "q" | "quit" => PlayCommand::Quit,
        "" if actions.contains(&Action::Deal) => PlayCommand::Act(Action::Deal),
        _ => PlayCommand::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TURN: [Action; 3] = [Action::Hit, Action::Stand, Action::Double];
    const INSURANCE: [Action; 2] = [Action::Insurance(true), Action::Insurance(false)];

    #[test]
    fn letters_and_words_map_to_actions() {
        for (line, action) in [
            ("h", Action::Hit),
            ("  HIT \n", Action::Hit),
            ("s", Action::Stand),
            ("d", Action::Double),
            ("p", Action::Split),
            ("u", Action::Surrender),
        ] {
            assert_eq!(parse_play_command(line, &TURN), PlayCommand::Act(action));
        }
    }

    #[test]
    fn y_and_n_answer_only_the_insurance_offer() {
        assert_eq!(
            parse_play_command("y", &INSURANCE),
            PlayCommand::Act(Action::Insurance(true))
        );
        assert_eq!(
            parse_play_command("No", &INSURANCE),
            PlayCommand::Act(Action::Insurance(false))
        );
        assert_eq!(parse_play_command("n", &TURN), PlayCommand::Unknown);
    }

    #[test]
    fn question_mark_asks_for_a_hint() {
        assert_eq!(parse_play_command("?", &TURN), PlayCommand::Hint);
        assert_eq!(parse_play_command("hint", &INSURANCE), PlayCommand::Hint);
        assert_eq!(parse_play_command("q", &TURN), PlayCommand::Quit);
        assert_eq!(parse_play_command("x", &TURN), PlayCommand::Unknown);
        assert_eq!(parse_play_command("", &TURN), PlayCommand::Unknown);
    }
}
