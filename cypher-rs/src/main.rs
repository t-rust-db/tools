// Copyright 2026 Schuberg Philis
// SPDX-License-Identifier: Apache-2.0
//! Cypher queries over a graph held in a SQLite file.

use std::io::{self, BufRead, IsTerminal};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::Parser;
use db_cli::{history_path, run_repl_with, OutputMode, Repl, ReplHandler, ReplOptions, Step};
use db_core::engine::row::{CreateOptions, RowEngine};
use db_core::engine::{Cell, Engine, QueryResult};

#[derive(Parser)]
#[command(version, about)]
struct Args {
    /// The database file.
    database: PathBuf,
    /// A query or `.schema [init]`. Without one, statements are read from
    /// the terminal or standard input.
    query: Option<String>,
    /// Output format: table, list, column, line, csv or json.
    #[arg(long, default_value = "table", value_parser = mode)]
    mode: OutputMode,
    /// Print the header row (list, column and csv).
    #[arg(long)]
    headers: bool,
}

fn mode(name: &str) -> Result<OutputMode, String> {
    OutputMode::parse(name).ok_or_else(|| "not an output format".to_string())
}

/// Holds only the path: each statement opens the file, so it sees what other
/// programs wrote since the last one.
struct Graph {
    path: PathBuf,
}

impl Graph {
    fn open(&self) -> Result<RowEngine, String> {
        if !self.path.exists() {
            return Err(format!(
                "no database at {} (.schema init creates one)",
                self.path.display()
            ));
        }
        RowEngine::open(&self.path).map_err(|e| e.to_string())
    }
}

/// Creates the graph tables, in a new file or an existing database.
fn init(path: &Path) -> Result<(), String> {
    if !path.exists() {
        return RowEngine::create(path, CreateOptions::default(), cypher::SCHEMA)
            .map(drop)
            .map_err(|e| e.to_string());
    }
    let mut engine = RowEngine::open(path).map_err(|e| e.to_string())?;
    let mut run = |sql: &str| engine.run_query(sql).map_err(|e| e.to_string());
    run("BEGIN")?;
    // No statement of the schema holds a `;` of its own. An error drops the
    // engine, and with it the open transaction.
    for statement in cypher::SCHEMA.split(';').map(str::trim) {
        if !statement.is_empty() {
            run(statement)?;
        }
    }
    run("COMMIT")?;
    Ok(())
}

impl ReplHandler for Graph {
    type Output = QueryResult;

    fn execute(&mut self, input: &str) -> Result<QueryResult, String> {
        cypher::run(&self.open()?, input).map_err(|e| e.to_string())
    }

    fn format(&self, output: &QueryResult, mode: OutputMode, headers: bool) -> String {
        let rows: Vec<Vec<String>> = output
            .rows
            .iter()
            .map(|row| row.iter().map(Cell::to_string).collect())
            .collect();
        let text = db_cli::render(mode, &output.columns, &rows, headers);
        text.trim_end_matches('\n').to_string()
    }

    fn command(&mut self, name: &str, arg: &str) -> Option<Vec<String>> {
        match (name, arg) {
            ("schema", "") => Some(vec![cypher::SCHEMA.trim_end().to_string()]),
            ("schema", "init") => Some(match init(&self.path) {
                Ok(()) => vec![format!("created node and edge in {}", self.path.display())],
                Err(e) => {
                    eprintln!("error: {e}");
                    Vec::new()
                }
            }),
            _ => None,
        }
    }

    fn help_extra(&self) -> Vec<String> {
        vec![
            ".schema        Show the graph tables".to_string(),
            ".schema init   Create the graph tables".to_string(),
        ]
    }

    fn banner(&self) -> Option<String> {
        Some("cypher-rs: end each query with ';', .help for commands".to_string())
    }
}

/// Feeds one line without a terminal; whether it went well.
fn feed(repl: &mut Repl<Graph>, line: &str) -> (bool, bool) {
    fn emit(step: Step) -> (bool, bool) {
        match step {
            Step::Continue => (true, false),
            Step::Print(text) => {
                if !text.is_empty() {
                    println!("{text}");
                }
                (true, false)
            }
            Step::Error(text) => {
                eprintln!("{text}");
                (false, false)
            }
            Step::Note(text) => {
                eprintln!("{text}");
                (true, false)
            }
            Step::Many(steps) => steps
                .into_iter()
                .map(emit)
                .fold((true, false), |a, b| (a.0 && b.0, a.1 || b.1)),
            Step::Quit => (true, true),
        }
    }
    emit(repl.feed_line(line))
}

/// `.schema init` reports its own failure, so it is run here for the exit
/// status to show it.
fn run_one(repl: &mut Repl<Graph>, database: &Path, text: &str) -> bool {
    let text = text.trim();
    if text.split_whitespace().eq([".schema", "init"]) {
        return init(database).map_err(|e| eprintln!("error: {e}")).is_ok();
    }
    if text.starts_with('.') {
        return feed(repl, text).0;
    }
    // The REPL runs a statement once it sees its `;`, so add a missing one.
    let ended = if text.ends_with(';') {
        text.to_string()
    } else {
        format!("{text}\n;")
    };
    feed(repl, &ended).0
}

fn main() -> ExitCode {
    if let Err(e) = uuid::register() {
        eprintln!("error: {e}");
        return ExitCode::FAILURE;
    }
    let args = Args::parse();
    let mut repl = Repl::new(Graph {
        path: args.database.clone(),
    });
    repl.set_mode(args.mode);
    repl.set_headers(args.headers);

    let ok = if let Some(query) = &args.query {
        run_one(&mut repl, &args.database, query)
    } else if io::stdin().is_terminal() {
        let history = history_path("cypher-rs");
        let options = ReplOptions {
            prompt: "cypher> ",
            continuation_prompt: "   ...> ",
            history_file: history.as_deref(),
        };
        run_repl_with(repl, options)
            .map_err(|e| eprintln!("error: {e}"))
            .is_ok()
    } else {
        piped(&mut repl, &args.database)
    };
    if ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

/// Runs every statement on standard input, carrying on after an error.
fn piped(repl: &mut Repl<Graph>, database: &Path) -> bool {
    let mut ok = true;
    for line in io::stdin().lock().lines() {
        let line = match line {
            Ok(line) => line,
            Err(e) => {
                eprintln!("error: {e}");
                return false;
            }
        };
        if !repl.is_buffering() && line.trim_start().starts_with(".schema") {
            ok &= run_one(repl, database, &line);
            continue;
        }
        let (fine, quit) = feed(repl, &line);
        ok &= fine;
        if quit {
            return ok;
        }
    }
    if repl.is_buffering() {
        ok &= feed(repl, ";").0;
    }
    ok
}
