use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

fn bj() -> Command {
    Command::new(env!("CARGO_BIN_EXE_bj"))
}

#[test]
fn seeded_random_demo_is_reproducible() {
    let args = ["demo", "--seed", "42", "--strategy", "random", "-n", "50"];
    let first = bj().args(args).output().unwrap();
    let second = bj().args(args).output().unwrap();

    assert!(first.status.success());
    assert_eq!(first.stdout, second.stdout);
    assert_eq!(first.stderr, second.stderr);
}

#[test]
fn zero_demo_count_is_rejected() {
    let output = bj().args(["demo", "-n", "0"]).output().unwrap();

    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("0 is not in 1.."));
}

#[test]
fn malformed_state_returns_an_error_instead_of_panicking() {
    let new_game = bj().args(["new", "--seed", "123"]).output().unwrap();
    assert!(new_game.status.success());

    let mut state: serde_json::Value = serde_json::from_slice(&new_game.stdout).unwrap();
    state["phase"] = serde_json::json!({
        "type": "PlayerTurn",
        "data": { "hand_index": 999 }
    });

    let mut child = bj()
        .arg("hit")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(serde_json::to_string(&state).unwrap().as_bytes())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);

    assert!(!output.status.success());
    assert!(stderr.contains("Invalid game state"));
    assert!(!stderr.contains("panicked"));
}

#[test]
fn interactive_play_quits_at_end_of_input() {
    // With stdin closed, `read_line` returns 0 bytes. That used to read as an
    // invalid command (mid-hand) or as "play again" (after one), so the loop
    // printed the table forever.
    for input in ["", "s\n"] {
        let mut child = bj()
            .args(["--no-color", "play", "--seed", "1"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
        let pid = child.id();
        let (done, finished) = mpsc::channel();
        thread::spawn(move || {
            // Read at most 1 MB, so a runaway loop blocks on the pipe instead
            // of filling memory until the timeout.
            let mut stdout = Vec::new();
            let read = child
                .stdout
                .take()
                .unwrap()
                .take(1_000_000)
                .read_to_end(&mut stdout);
            let _ = done.send(
                read.and_then(|_| child.wait())
                    .map(|status| (status, stdout)),
            );
        });
        let Ok(output) = finished.recv_timeout(Duration::from_secs(10)) else {
            let _ = Command::new("kill").args(["-9", &pid.to_string()]).status();
            panic!("bj play did not exit at end of input {input:?}");
        };
        let (status, stdout) = output.unwrap();
        let stdout = String::from_utf8_lossy(&stdout);

        assert!(status.success(), "{input:?}");
        assert!(stdout.ends_with("Thanks for playing!\n"), "{input:?}");
        assert!(stdout.len() < 10_000, "{input:?}: {} bytes", stdout.len());
    }
}

fn pipe(args: &[&str], input: &[u8]) -> std::process::Output {
    let mut child = bj()
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(input).unwrap();
    child.wait_with_output().unwrap()
}

/// Plays `rounds` rounds through the stateless commands, standing on every
/// hand and dealing the next round with `bj deal`. Returns the final state and
/// the cards left in the shoe after each deal.
fn stateless_rounds(seed: &str, rounds: usize) -> (serde_json::Value, Vec<usize>) {
    let mut state = bj().args(["new", "--seed", seed]).output().unwrap().stdout;
    let mut remaining = Vec::new();
    for round in 0..rounds {
        // Settle the round, then deal the next one.
        for _ in 0..8 {
            let value: serde_json::Value = serde_json::from_slice(&state).unwrap();
            let action = match value["phase"]["type"].as_str().unwrap() {
                "Finished" => break,
                "Insurance" => "insurance",
                _ => "stand",
            };
            let output = pipe(&[action], &state);
            assert!(output.status.success(), "{action}: {output:?}");
            state = output.stdout;
        }
        let output = pipe(&["deal"], &state);
        assert!(output.status.success(), "round {round}: {output:?}");
        state = output.stdout;
        let value: serde_json::Value = serde_json::from_slice(&state).unwrap();
        let cards = value["deck"]["cards"].as_array().unwrap().len();
        let dealt = value["deck"]["dealt"].as_u64().unwrap() as usize;
        remaining.push(cards - dealt);
    }
    (serde_json::from_slice(&state).unwrap(), remaining)
}

#[test]
fn deal_starts_the_next_round_from_the_saved_shoe() {
    let (state, remaining) = stateless_rounds("8", 12);
    // Twelve rounds from one six-deck shoe, so the shoe keeps going down.
    assert!(
        remaining.windows(2).all(|pair| pair[1] < pair[0]),
        "{remaining:?}"
    );
    // The same seed and moves give the same table.
    assert_eq!(stateless_rounds("8", 12).0, state);
}

#[test]
fn interactive_play_deals_many_rounds_from_one_shoe() {
    let config = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("one-deck.toml");
    std::fs::write(&config, "num_decks = 1\nallow_insurance = false\n").unwrap();
    // Stand, then press Enter to play again, for 40 rounds: a one-deck shoe
    // has to reshuffle several times.
    let input = "s\n\n".repeat(40) + "s\nn\n";
    let output = pipe(
        &[
            "--no-color",
            "play",
            "--seed",
            "4",
            "--config",
            config.to_str().unwrap(),
        ],
        input.as_bytes(),
    );
    std::fs::remove_file(&config).unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "{output:?}");
    assert!(!stdout.contains("Error"), "{stdout}");
    assert!(stdout.ends_with("Thanks for playing!\n"));
}

#[test]
fn hint_prints_the_basic_strategy_move_as_a_command() {
    // Follow the hint through a few seeded rounds: each one must be a command
    // that applies to the saved game.
    for seed in ["1", "2", "3", "4", "5", "6"] {
        let mut state = bj().args(["new", "--seed", seed]).output().unwrap().stdout;
        for _ in 0..12 {
            let hint = pipe(&["hint"], &state);
            assert!(hint.status.success(), "{hint:?}");
            let command = String::from_utf8(hint.stdout).unwrap();
            let args: Vec<&str> = command.split_whitespace().collect();
            assert!(!args.is_empty());
            let next = pipe(&args, &state);
            assert!(next.status.success(), "{command}: {next:?}");
            state = next.stdout;
            if args == ["deal"] {
                break;
            }
        }
    }
}

#[test]
fn hint_rejects_a_damaged_save() {
    let output = pipe(&["hint"], b"{}");
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("Failed to parse game state"));
}

#[test]
fn question_mark_gives_a_hint_during_play() {
    let output = pipe(&["--no-color", "play", "--seed", "1"], b"?\nq\n");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "{output:?}");
    assert!(stdout.contains("Hint: basic strategy says "), "{stdout}");
    assert!(stdout.contains("?=hint"), "{stdout}");
    assert!(!stdout.contains("Invalid command"), "{stdout}");
}

#[test]
fn a_save_with_rules_a_config_file_would_reject_is_refused() {
    let new_game = bj().args(["new", "--seed", "9"]).output().unwrap();
    let state: serde_json::Value = serde_json::from_slice(&new_game.stdout).unwrap();
    for (field, value) in [
        ("max_splits", serde_json::json!(50)),
        ("blackjack_pays", serde_json::json!(-1.5)),
        ("num_decks", serde_json::json!(0)),
        ("reshuffle_threshold", serde_json::json!(0.0)),
    ] {
        let mut edited = state.clone();
        edited["config"][field] = value;
        let output = pipe(&["stand"], edited.to_string().as_bytes());
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "{field}");
        assert!(stderr.contains("Saved game rules"), "{field}: {stderr}");

        let output = pipe(&["hint"], edited.to_string().as_bytes());
        assert!(!output.status.success(), "hint with {field}");
    }
    // The untouched save still plays.
    assert!(pipe(&["stand"], state.to_string().as_bytes())
        .status
        .success());
}

#[test]
fn hint_after_standing_leaves_the_round_settled() {
    let output = pipe(&["--no-color", "play", "--seed", "1"], b"s\n?\nq\n");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "{output:?}");
    assert!(
        stdout.contains("Hint: basic strategy says deal again (Enter)"),
        "{stdout}"
    );
    assert_eq!(stdout.matches("Play again?").count(), 2);
}
