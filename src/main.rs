//! Pegasus, a Super Mastermind solver: 5 pegs, 8 colours, repeats allowed.
//!
//!   pegasus play               suggest guesses while you play a real game
//!   pegasus show 47718         the guesses it makes when the secret is 47718
//!   pegasus test               play the built-in strategy against every code
//!   pegasus build [...]        search for a new strategy, then test it

mod game;
mod search;

use game::*;
use search::{build, Policy, Tree};
use std::io::{BufRead, Write};
use std::time::Instant;

/// The precomputed strategy: one line per secret, listing the guesses made.
const STRATEGY: &str = include_str!("../strategy.txt");

const USAGE: &str = "usage:
  pegasus play
  pegasus show CODE
  pegasus test [FILE]
  pegasus build [--entropy] [--opening 11223] [--exact 20] [--width 10,5,2] [--save FILE]";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        Some("play") => load(STRATEGY).and_then(|t| play(&t)),
        Some("show") => args.get(1).and_then(|s| parse_code(s)).ok_or(USAGE.into()).and_then(show_game),
        Some("test") => match args.get(1) {
            Some(file) => std::fs::read_to_string(file).map_err(|e| e.to_string()).and_then(|s| load(&s)),
            None => load(STRATEGY),
        }
        .and_then(|t| test(&t)),
        Some("build") => build_command(&args[1..]),
        _ => Err(USAGE.into()),
    };
    if let Err(message) = result {
        eprintln!("{message}");
        std::process::exit(1);
    }
}

/// Plays one game the way a person would score it, from the rules alone.
fn guesses_for(tree: &Tree, secret: Code) -> Result<Vec<Code>, String> {
    let mut node = tree;
    let mut guesses = vec![];
    loop {
        guesses.push(node.guess);
        let (black, white) = feedback_by_rules(node.guess, secret);
        if black == PEGS {
            return Ok(guesses);
        }
        let fb = pack(black, white);
        node = match node.next.iter().find(|n| n.0 == fb) {
            Some(n) => &n.1,
            None => return Err(format!("the strategy has no move left for secret {}", show(secret))),
        };
    }
}

fn test(tree: &Tree) -> Result<(), String> {
    let mut by_turns = vec![0u32; 32];
    let mut total = 0;
    for secret in 0..CODES as Code {
        let turns = guesses_for(tree, secret)?.len();
        by_turns[turns] += 1;
        total += turns;
    }
    println!("Opening guess   {}", show(tree.guess));
    println!("Codes solved    {} of {CODES}", by_turns.iter().sum::<u32>());
    println!("Total guesses   {total}");
    println!("Average         {:.4}", total as f64 / CODES as f64);
    println!("Worst case      {}", by_turns.iter().rposition(|&k| k > 0).unwrap());
    println!("\nGuesses   Codes   Share");
    for (turns, &k) in by_turns.iter().enumerate().filter(|(_, &k)| k > 0) {
        println!("{turns:>7} {k:>7} {:>6.2}%", 100.0 * k as f64 / CODES as f64);
    }
    Ok(())
}

fn show_game(secret: Code) -> Result<(), String> {
    for (i, guess) in guesses_for(&load(STRATEGY)?, secret)?.into_iter().enumerate() {
        let (black, white) = feedback_by_rules(guess, secret);
        println!("{}. {}   {black} black, {white} white", i + 1, show(guess));
    }
    Ok(())
}

fn play(tree: &Tree) -> Result<(), String> {
    println!("Colours are the digits 1 to 8. After each guess, type the answer as");
    println!("two numbers: blacks (right colour, right place), then whites (right");
    println!("colour, wrong place). Example: 1 2\n");
    let mut node = tree;
    let mut lines = std::io::stdin().lock().lines();
    for turn in 1.. {
        let fb = loop {
            print!("Guess {turn}: {}   answer? ", show(node.guess));
            std::io::stdout().flush().map_err(|e| e.to_string())?;
            let Some(Ok(line)) = lines.next() else { return Ok(()) };
            match parse_answer(&line) {
                Some(fb) => break fb,
                None => println!("Please type two numbers that add up to at most {PEGS}, such as 1 2."),
            }
        };
        if fb == WIN {
            println!("Solved in {turn}.");
            break;
        }
        match node.next.iter().find(|n| n.0 == fb) {
            Some(n) => node = &n.1,
            None => return Err("No code fits all of those answers, so one of them must be wrong.".into()),
        }
    }
    Ok(())
}

fn parse_answer(line: &str) -> Option<usize> {
    let digits: Vec<usize> =
        line.chars().filter(|c| !" ,".contains(*c)).map(|c| c.to_digit(10).map(|d| d as usize)).collect::<Option<_>>()?;
    match digits[..] {
        [black, white] if black + white <= PEGS => Some(pack(black, white)),
        _ => None,
    }
}

fn build_command(args: &[String]) -> Result<(), String> {
    let (mut entropy, mut opening, mut exact, mut width) = (false, parse_code("11223").unwrap(), 20, vec![10, 5, 2]);
    let mut save = None;
    let mut it = args.iter();
    while let Some(flag) = it.next() {
        let mut value = || it.next().ok_or(USAGE.to_string());
        match flag.as_str() {
            "--entropy" => entropy = true,
            "--opening" => opening = parse_code(value()?).ok_or(USAGE)?,
            "--exact" => exact = value()?.parse().map_err(|_| USAGE)?,
            "--width" => {
                width = value()?.split(',').map(str::parse).collect::<Result<_, _>>().map_err(|_| USAGE)?;
                if width.contains(&0) {
                    return Err("--width needs numbers of at least 1".into());
                }
            }
            "--save" => save = Some(value()?),
            _ => return Err(USAGE.into()),
        }
    }
    let policy = if entropy { Policy::entropy() } else { Policy::lookahead(exact, width) };
    let start = Instant::now();
    let tree = build(&Tables::new(), &policy, opening, true);
    println!("Built in {:.1} s\n", start.elapsed().as_secs_f64());
    test(&tree)?;
    if let Some(file) = save {
        let mut out = String::new();
        for secret in 0..CODES as Code {
            let line: Vec<String> = guesses_for(&tree, secret)?.into_iter().map(show).collect();
            out += &line.join(" ");
            out.push('\n');
        }
        std::fs::write(file, out).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Rebuilds the decision tree from the game played for each secret. Fails if
/// two games ever disagree about what to guess after the same answers.
fn load(text: &str) -> Result<Tree, String> {
    let mut root: Option<Tree> = None;
    for line in text.lines() {
        let game: Option<Vec<Code>> = line.split_whitespace().map(parse_code).collect();
        let game = game.filter(|g| !g.is_empty()).ok_or("the strategy file has a malformed line")?;
        let secret = game[game.len() - 1];
        let mut node = root.get_or_insert(Tree { guess: game[0], next: vec![] });
        for (i, &guess) in game.iter().enumerate() {
            if i > 0 {
                let (black, white) = feedback_by_rules(game[i - 1], secret);
                let fb = pack(black, white);
                let at = node.next.iter().position(|n| n.0 == fb).unwrap_or_else(|| {
                    node.next.push((fb, Tree { guess, next: vec![] }));
                    node.next.len() - 1
                });
                node = &mut node.next[at].1;
            }
            if node.guess != guess {
                return Err(format!("the strategy file contradicts itself: {line}"));
            }
        }
    }
    root.ok_or("the strategy file is empty".into())
}
