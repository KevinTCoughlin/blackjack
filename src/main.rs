//! Blackjack CLI - Unix-philosophy blackjack game.
//!
//! A stateless, composable blackjack game that reads state from stdin,
//! processes an action, and outputs new state to stdout.

use std::io::{self, BufRead, Write};
use std::thread;
use std::time::Duration;

use clap::{Parser, Subcommand};
use rand::SeedableRng;
use rand_chacha::ChaCha8Rng;

use blackjack::{
    decide_action, decide_action_with_rng, format_game_state, hint, parse_play_command,
    set_color_enabled, Action, GameConfig, GameState, HandOutcome, Outcome, OutputFormat,
    PlayCommand, Strategy, PLAY_CONTROLS,
};

#[derive(Parser)]
#[command(name = "bj")]
#[command(author = "Kevin Coughlin")]
#[command(version)]
#[command(about = "A Unix-philosophy blackjack game", long_about = None)]
struct Cli {
    /// Disable colored output
    #[arg(long, global = true)]
    no_color: bool,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Start a new game (outputs initial state after dealing)
    New {
        /// Output format: json or pretty
        #[arg(short, long, default_value = "json")]
        format: String,

        /// Path to custom configuration file (TOML)
        #[arg(short, long)]
        config: Option<String>,

        /// Seed for reproducible shuffling
        #[arg(long)]
        seed: Option<u64>,
    },

    /// Deal the next round from the same shoe (after a round is finished)
    Deal {
        /// Output format: json or pretty
        #[arg(short, long, default_value = "json")]
        format: String,
    },

    /// Take a hit (draw another card)
    Hit {
        /// Output format: json or pretty
        #[arg(short, long, default_value = "json")]
        format: String,
    },

    /// Stand (stop drawing cards)
    Stand {
        /// Output format: json or pretty
        #[arg(short, long, default_value = "json")]
        format: String,
    },

    /// Double down (double bet, take one card, then stand)
    Double {
        /// Output format: json or pretty
        #[arg(short, long, default_value = "json")]
        format: String,
    },

    /// Split a pair into two hands
    Split {
        /// Output format: json or pretty
        #[arg(short, long, default_value = "json")]
        format: String,
    },

    /// Surrender (give up half the bet)
    Surrender {
        /// Output format: json or pretty
        #[arg(short, long, default_value = "json")]
        format: String,
    },

    /// Accept or decline insurance
    Insurance {
        /// Accept insurance bet
        #[arg(short, long)]
        accept: bool,

        /// Output format: json or pretty
        #[arg(short, long, default_value = "json")]
        format: String,
    },

    /// Print the basic strategy move for the game on stdin, as a bj command
    Hint,

    /// Interactive play mode
    Play {
        /// Path to custom configuration file (TOML)
        #[arg(short, long)]
        config: Option<String>,

        /// Seed for reproducible shuffling
        #[arg(long)]
        seed: Option<u64>,
    },

    /// Demo mode - automated play with basic strategy
    Demo {
        /// Number of games to play
        #[arg(short = 'n', long, default_value = "1", value_parser = clap::value_parser!(u32).range(1..))]
        count: u32,

        /// Delay between actions in milliseconds (for visual demos)
        #[arg(short, long, default_value = "0")]
        delay: u64,

        /// Strategy to use: basic, random, never_bust
        #[arg(short, long, default_value = "basic")]
        strategy: String,

        /// Seed for reproducible results
        #[arg(long)]
        seed: Option<u64>,

        /// Show verbose output for each action
        #[arg(short, long)]
        verbose: bool,

        /// Path to custom configuration file (TOML)
        #[arg(short, long)]
        config: Option<String>,
    },

    /// Show the current rules from configuration
    Rules {
        /// Path to custom configuration file (TOML)
        #[arg(short, long)]
        config: Option<String>,
    },
}

fn main() {
    let cli = Cli::parse();

    // Handle --no-color flag
    if cli.no_color {
        set_color_enabled(false);
    }

    let result = match cli.command {
        Commands::New {
            format,
            config,
            seed,
        } => cmd_new(&format, config.as_deref(), seed),
        Commands::Deal { format } => cmd_action(Action::Deal, &format),
        Commands::Hit { format } => cmd_action(Action::Hit, &format),
        Commands::Stand { format } => cmd_action(Action::Stand, &format),
        Commands::Double { format } => cmd_action(Action::Double, &format),
        Commands::Split { format } => cmd_action(Action::Split, &format),
        Commands::Surrender { format } => cmd_action(Action::Surrender, &format),
        Commands::Insurance { accept, format } => cmd_action(Action::Insurance(accept), &format),
        Commands::Hint => cmd_hint(),
        Commands::Play { config, seed } => cmd_play(config.as_deref(), seed),
        Commands::Demo {
            count,
            delay,
            strategy,
            seed,
            verbose,
            config,
        } => cmd_demo(count, delay, &strategy, seed, verbose, config.as_deref()),
        Commands::Rules { config } => cmd_rules(config.as_deref()),
    };

    if let Err(e) = result {
        eprintln!("Error: {}", e);
        std::process::exit(1);
    }
}

fn load_config(path: Option<&str>) -> Result<GameConfig, String> {
    match path {
        Some(p) => GameConfig::from_file(p).map_err(|e| e.to_string()),
        None => Ok(GameConfig::default()),
    }
}

fn parse_format(format: &str) -> Result<OutputFormat, String> {
    format.parse()
}

fn cmd_new(format: &str, config_path: Option<&str>, seed: Option<u64>) -> Result<(), String> {
    let config = load_config(config_path)?;
    let format = parse_format(format)?;

    let mut state = match seed {
        Some(s) => GameState::with_seed(config, s),
        None => GameState::new(config),
    };

    // Deal initial cards
    state.apply(Action::Deal).map_err(|e| e.to_string())?;

    println!("{}", format_game_state(&state, format));
    Ok(())
}

/// Reads a saved game from stdin.
fn read_state() -> Result<GameState, String> {
    let mut input = String::new();
    let stdin = io::stdin();
    for line in stdin.lock().lines() {
        input.push_str(&line.map_err(|e| e.to_string())?);
        input.push('\n');
    }

    let state: GameState = serde_json::from_str(&input)
        .map_err(|e| format!("Failed to parse game state from stdin: {}", e))?;
    // The rules travel with the game. Hold them to the limits a --config file
    // must meet, so an edited save cannot play 20 split hands or pay a
    // blackjack less than nothing.
    state
        .config
        .validate()
        .map_err(|e| format!("Saved game rules: {e}"))?;
    Ok(state)
}

fn cmd_action(action: Action, format: &str) -> Result<(), String> {
    let format = parse_format(format)?;
    let mut state = read_state()?;

    // Apply the action
    state.apply(action).map_err(|e| e.to_string())?;

    println!("{}", format_game_state(&state, format));
    Ok(())
}

/// The `bj` command that plays an action.
fn command_for(action: &Action) -> &'static str {
    match action {
        Action::Deal => "deal",
        Action::Hit => "hit",
        Action::Stand => "stand",
        Action::Double => "double",
        Action::Split => "split",
        Action::Surrender => "surrender",
        Action::Insurance(true) => "insurance --accept",
        Action::Insurance(false) => "insurance",
    }
}

/// A hint at `bj play`: the move, and the key that plays it.
fn play_hint(action: &Action) -> &'static str {
    match action {
        Action::Deal => "deal again (Enter)",
        Action::Hit => "hit (h)",
        Action::Stand => "stand (s)",
        Action::Double => "double (d)",
        Action::Split => "split (p)",
        Action::Surrender => "surrender (u)",
        Action::Insurance(true) => "take insurance (y)",
        Action::Insurance(false) => "no insurance (n)",
    }
}

fn cmd_hint() -> Result<(), String> {
    let state = read_state()?;
    let action = hint(&state).ok_or_else(|| {
        state
            .validate()
            .err()
            .map_or("No move to make".to_string(), |e| e.to_string())
    })?;
    println!("{}", command_for(&action));
    Ok(())
}

fn cmd_play(config_path: Option<&str>, seed: Option<u64>) -> Result<(), String> {
    let config = load_config(config_path)?;

    let mut state = match seed {
        Some(s) => GameState::with_seed(config, s),
        None => GameState::new(config),
    };

    println!("Welcome to Blackjack!");
    println!("Commands: {PLAY_CONTROLS}");
    println!();

    // Initial deal
    state.apply(Action::Deal).map_err(|e| e.to_string())?;

    loop {
        // Show current state
        println!("{}", format_game_state(&state, OutputFormat::Pretty));

        if state.is_finished() {
            print!("Play again? (Y/n): ");
            io::stdout().flush().ok();

            let mut input = String::new();
            // End of input (Ctrl-D, or a closed pipe) quits rather than dealing
            // again forever.
            if !matches!(io::stdin().read_line(&mut input), Ok(read) if read > 0) {
                break;
            }

            let response = input.trim().to_lowercase();
            // Default to yes - only quit on explicit 'n'
            if response == "n" || response == "no" || response == "q" {
                break;
            } else {
                // The next round comes from the same shoe, which reshuffles
                // when it falls to the configured threshold.
                state.apply(Action::Deal).map_err(|e| e.to_string())?;
                continue;
            }
        }

        let actions = state.available_actions();
        if actions.is_empty() {
            continue;
        }

        print!("> ");
        io::stdout().flush().ok();

        let mut input = String::new();
        if !matches!(io::stdin().read_line(&mut input), Ok(read) if read > 0) {
            break;
        }

        let action = match parse_play_command(&input, &actions) {
            PlayCommand::Act(action) => action,
            PlayCommand::Hint => {
                if let Some(action) = hint(&state) {
                    println!("Hint: basic strategy says {}", play_hint(&action));
                }
                continue;
            }
            PlayCommand::Quit => break,
            PlayCommand::Unknown => {
                println!("Invalid command. Try: {PLAY_CONTROLS}");
                continue;
            }
        };

        if actions.contains(&action) {
            if let Err(e) = state.apply(action) {
                println!("Error: {}", e);
            }
        } else {
            println!("Action not available");
        }
    }

    println!("Thanks for playing!");
    Ok(())
}

fn cmd_demo(
    count: u32,
    delay: u64,
    strategy_str: &str,
    seed: Option<u64>,
    verbose: bool,
    config_path: Option<&str>,
) -> Result<(), String> {
    let config = load_config(config_path)?;
    let strategy: Strategy = strategy_str.parse()?;

    let mut stats = DemoStats::default();

    // Every game is dealt from one shoe, which reshuffles when it falls to the
    // configured threshold.
    let mut state = match seed {
        Some(s) => GameState::with_seed(config, s),
        None => GameState::new(config),
    };
    let mut strategy_rng = seed.map(ChaCha8Rng::seed_from_u64);

    for game_num in 0..count {
        if verbose {
            println!("=== Game {} ===", game_num + 1);
        }

        if state.is_finished() {
            if verbose {
                println!("Action: {:?}", Action::Deal);
            }
            state.apply(Action::Deal).map_err(|e| e.to_string())?;
        }

        // Play the game
        while !state.is_finished() {
            let action = match strategy_rng.as_mut() {
                Some(rng) => decide_action_with_rng(&state, strategy, rng),
                None => decide_action(&state, strategy),
            };
            if let Some(action) = action {
                if verbose {
                    println!("{}", format_game_state(&state, OutputFormat::Pretty));
                    println!("Action: {:?}", action);

                    if delay > 0 {
                        thread::sleep(Duration::from_millis(delay));
                    }
                }

                state.apply(action).map_err(|e| e.to_string())?;
            } else {
                break;
            }
        }

        if verbose {
            println!("{}", format_game_state(&state, OutputFormat::Pretty));
            println!();
        }

        for outcome in &state.outcomes {
            stats.record(outcome);
        }
    }

    stats.print(count);
    Ok(())
}

/// Running totals for `bj demo`. Wide types, so a long run neither wraps the
/// counts nor loses the net payout to `f32` rounding: summed in `f32`, 20 million
/// random-strategy games were 6,000 units out, and a 6:5 table drifted too.
#[derive(Debug, Default)]
struct DemoStats {
    wins: u64,
    losses: u64,
    pushes: u64,
    blackjacks: u64,
    total_payout: f64,
}

impl DemoStats {
    fn record(&mut self, outcome: &HandOutcome) {
        self.total_payout += f64::from(outcome.payout);
        match outcome.outcome {
            Outcome::Win => self.wins += 1,
            Outcome::Lose | Outcome::Bust | Outcome::Surrender => self.losses += 1,
            Outcome::Push => self.pushes += 1,
            Outcome::Blackjack => {
                self.wins += 1;
                self.blackjacks += 1;
            }
        }
    }

    fn total_hands(&self) -> u64 {
        self.wins + self.losses + self.pushes
    }

    /// `part` as a percentage of the hands played.
    fn percent(&self, part: f64) -> f64 {
        part / self.total_hands() as f64 * 100.0
    }

    fn print(&self, games: u32) {
        println!(
            "=== Statistics ({} games, {} hands) ===",
            games,
            self.total_hands()
        );
        println!(
            "Wins:       {} ({:.1}%)",
            self.wins,
            self.percent(self.wins as f64)
        );
        println!(
            "Losses:     {} ({:.1}%)",
            self.losses,
            self.percent(self.losses as f64)
        );
        println!(
            "Pushes:     {} ({:.1}%)",
            self.pushes,
            self.percent(self.pushes as f64)
        );
        println!("Blackjacks: {}", self.blackjacks);
        println!(
            "Net payout: {:.2} units ({:.2}%)",
            self.total_payout,
            self.percent(self.total_payout)
        );
    }
}

fn cmd_rules(config_path: Option<&str>) -> Result<(), String> {
    let config = load_config(config_path)?;

    println!("=== Blackjack Rules ===");
    println!();
    println!("Deck Configuration:");
    println!("  Number of decks: {}", config.num_decks);
    println!(
        "  Reshuffle at: {:.0}% remaining",
        config.reshuffle_threshold * 100.0
    );
    println!();
    println!("Dealer Rules:");
    println!(
        "  Dealer stands on soft 17: {}",
        if config.dealer_stands_soft_17 {
            "Yes"
        } else {
            "No"
        }
    );
    println!(
        "  Dealer peeks for blackjack: {}",
        if config.dealer_peeks { "Yes" } else { "No" }
    );
    println!();
    println!("Player Options:");
    println!(
        "  Double down: {}",
        if config.allow_double { "Yes" } else { "No" }
    );
    println!("  Double on: {:?}", config.double_on);
    println!(
        "  Double after split: {}",
        if config.allow_double_after_split {
            "Yes"
        } else {
            "No"
        }
    );
    println!("  Split: {}", if config.allow_split { "Yes" } else { "No" });
    println!("  Max splits: {} hands", config.max_splits);
    println!(
        "  Resplit aces: {}",
        if config.allow_resplit_aces {
            "Yes"
        } else {
            "No"
        }
    );
    println!(
        "  Hit split aces: {}",
        if config.allow_hit_split_aces {
            "Yes"
        } else {
            "No"
        }
    );
    println!(
        "  Surrender: {}",
        if config.allow_surrender { "Yes" } else { "No" }
    );
    println!("  Surrender type: {:?}", config.surrender_type);
    println!(
        "  Insurance: {}",
        if config.allow_insurance { "Yes" } else { "No" }
    );
    println!();
    println!("Payouts:");
    println!("  Blackjack pays: {:.2}:1", config.blackjack_pays);
    println!("  Insurance pays: {:.2}:1", config.insurance_pays);
    println!();
    println!("Special Rules:");
    println!(
        "  Five card charlie: {}",
        if config.five_card_charlie {
            "Yes"
        } else {
            "No"
        }
    );

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn outcome(outcome: Outcome, payout: f32) -> HandOutcome {
        HandOutcome {
            hand_index: 0,
            outcome,
            payout,
        }
    }

    /// 20 million hands of a 6:5 table, as a long `bj demo` plays them. An
    /// `f32` total stops counting small payouts long before this.
    #[test]
    fn demo_totals_stay_exact_over_a_long_run() {
        let mut stats = DemoStats::default();
        let rounds = 5_000_000u64;
        for _ in 0..rounds {
            stats.record(&outcome(Outcome::Lose, -1.0));
            stats.record(&outcome(Outcome::Bust, -2.0));
            stats.record(&outcome(Outcome::Blackjack, 1.2));
            stats.record(&outcome(Outcome::Surrender, -0.5));
        }
        let expected = rounds as f64 * (-1.0 - 2.0 + f64::from(1.2f32) - 0.5);
        assert!(
            (stats.total_payout - expected).abs() < 0.01,
            "{} vs {}",
            stats.total_payout,
            expected
        );
        assert_eq!(stats.total_hands(), 4 * rounds);
        assert_eq!(stats.wins, rounds);
        assert_eq!(stats.blackjacks, rounds);
        assert_eq!(stats.losses, 3 * rounds);
    }
}
