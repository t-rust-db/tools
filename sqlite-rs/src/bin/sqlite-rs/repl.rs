// Copyright 2026 Schuberg Philis
// SPDX-License-Identifier: Apache-2.0
//! `repl <file>`: a minimal read-eval-print loop (#365) — the CLI
//! surface transaction control (#356/#360) actually needs. `exec`
//! (#358) already runs a `;`-separated multi-statement *script* in one
//! shot; this drives the same [`RowEngine`] interactively from stdin,
//! so `BEGIN`/a write/`SELECT`/`COMMIT`/`ROLLBACK` can be typed one at a
//! time and see each other's effects, an uncommitted write included, and
//! `PRAGMA foreign_keys` holds for the session.
//!
//! Deliberately minimal, per the issue's explicit scope-down: no
//! `-csv`/`-explain`/`EXPLAIN QUERY PLAN` (those stay `query`-only). A
//! `;` inside a string/blob literal never ends a statement early —
//! `ends_with_semicolon` goes through the real tokenizer, not a
//! newline-oblivious `str::ends_with(';')`.
//!
//! Line editing and history (#551; hand-rolled per #558, then handed to
//! db-cli in t-rust-db/sqlite-rs#14): input is read through
//! [`db_cli::Readline`] — up/down arrow and Ctrl-P/N history, emacs
//! keys, tab completion via [`crate::completion::SchemaCompleter`] and
//! tokenizer-backed highlighting via [`crate::highlight::SqlHighlighter`]
//! — falling back to plain line reads (no prompt, like `sqlite3`) when
//! stdin isn't a tty (piped scripts, as used by every test in this
//! crate). History persists across sessions at [`db_cli::history_path`]
//! (`$XDG_STATE_HOME/sqlite-rs/history`, else `~/.local/state/…`, #128);
//! loading/saving is best-effort — a missing `$HOME`/`$XDG_STATE_HOME`
//! or an unwritable history file never blocks the session.
//!
//! The loop itself is db-cli's (`db_cli::Repl` + `run_repl_with_editor`,
//! t-rust-db/sqlite-rs#15): statement buffering, the built-in
//! dot-commands (`.help`, `.quit`/`.exit`, `.mode`, `.headers`, `.color`)
//! and stdout/stderr routing live there; this file is the
//! [`db_cli::ReplHandler`] that plugs sqlite-rs in — statement
//! completion via the real tokenizer (`ends_with_semicolon` /
//! `split_statements`), execution on the session's `RowEngine`, rendering
//! via `mode.rs::print_rows` (the byte-oriented `list`/`csv`/`column`/
//! `line` renderers) or db-cli's own `table`/`json`, and the engine
//! dot-commands (#478, #495: `.tables`, `.version`, `.schema`, `.dump`,
//! `.databases`, `.indices`), all `sqlite3`-style prefix-matched.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::rc::Rc;

use db_cli::{run_repl_with_editor, OutputMode, Readline, Repl, ReplHandler, ReplOptions};
use db_core::engine::row::RowEngine;
use db_core::engine::{Cell, Engine};
use db_core::parser::row::{ends_with_semicolon, split_statements};
use db_core::storage::row::btree::TableCursor;
use db_core::storage::row::record::Value;
use db_core::storage::row::schema::{read_schema, read_views, TableSchema, ViewSchema};

use crate::common::{create_if_missing, fatal};
use crate::completion::SchemaCompleter;
use crate::dot_commands::{
    print_databases, print_dump, print_indices, print_schema, print_version, HELP_ENTRIES,
};
use crate::highlight::SqlHighlighter;
use crate::mode::print_rows;
use crate::pragma_query::{execute_pragma_query, parse_pragma_query};
use crate::query::write_list_row;
use crate::tables::{list_table_and_view_names, print_table_names};

/// One statement's printable result.
pub enum ReplOutput {
    /// A write or control statement with nothing to show.
    Nothing,
    /// A `SELECT`-shaped result set: column labels (see [`derive_headers`])
    /// and decoded rows, rendered per `.mode`/`.headers`.
    Rows {
        columns: Vec<String>,
        rows: Vec<Vec<Value>>,
    },
    /// CLI-layer pragma rows (ADR-0029), always `list`-rendered as before.
    Text(Vec<Vec<String>>),
}

/// sqlite-rs's [`ReplHandler`]: one [`RowEngine`] for the session, plus
/// the schema snapshot the tab completer reads.
struct SqliteHandler {
    engine: RowEngine,
    db_path: PathBuf,
    completion_schemas: Rc<RefCell<Vec<TableSchema>>>,
}

impl SqliteHandler {
    /// Best-effort: a schema read error just means "no completion
    /// candidates from the schema", never a fatal error for the REPL.
    fn refresh_completion_schemas(&self) {
        let source = self.engine.page_source();
        let header = self.engine.header();
        let mut cursor = TableCursor::new(&source, header, 1);
        *self.completion_schemas.borrow_mut() =
            read_schema(&mut cursor, header.text_encoding).unwrap_or_default();
    }

    fn schemas_and_views(&self) -> Result<(Vec<TableSchema>, Vec<ViewSchema>), String> {
        let source = self.engine.page_source();
        let header = self.engine.header();
        let mut schema_cursor = TableCursor::new(&source, header, 1);
        let schemas =
            read_schema(&mut schema_cursor, header.text_encoding).map_err(|e| e.to_string())?;
        let mut view_cursor = TableCursor::new(&source, header, 1);
        let views =
            read_views(&mut view_cursor, header.text_encoding).map_err(|e| e.to_string())?;
        Ok((schemas, views))
    }

    /// Runs one already-complete statement on the session's engine, which
    /// carries the open transaction and `PRAGMA foreign_keys` from one
    /// statement to the next. Errors come back as the message only —
    /// db-cli prefixes them with `Error: ` (see
    /// [`ReplHandler::error_line`]) and sends them to stderr — and never
    /// end the session, matching `sqlite3`.
    fn run_one_statement(&mut self, stmt: &str) -> Result<ReplOutput, String> {
        // #489: the CLI-layer pragmas (ADR-0029) are answered here; any
        // other `PRAGMA` is the engine's.
        if let Some(pragma) = parse_pragma_query(stmt) {
            let (schemas, views) = self.schemas_and_views()?;
            let rows = execute_pragma_query(
                &pragma,
                &schemas,
                &views,
                self.engine.header(),
                &self.db_path,
            )
            .map_err(|e| e.to_string())?;
            return Ok(ReplOutput::Text(rows));
        }

        let result = self.engine.run_query(stmt).map_err(|e| e.message)?;
        if result.rows.is_empty() {
            return Ok(ReplOutput::Nothing);
        }
        Ok(ReplOutput::Rows {
            columns: result.columns,
            rows: result
                .rows
                .into_iter()
                .map(|row| row.into_iter().map(value).collect())
                .collect(),
        })
    }
}

/// The renderers' value for one of the engine's result cells.
fn value(cell: Cell) -> Value {
    match cell {
        Cell::Null => Value::Null,
        Cell::Int(n) => Value::Integer(n),
        Cell::Real(f) => Value::Real(f),
        Cell::Bool(b) => Value::Integer(b.into()),
        Cell::Text(s) => Value::Text(s.into()),
        Cell::Blob(b) => Value::Blob(b.into()),
        // Only the batch engine makes these.
        decimal @ Cell::Decimal { .. } => Value::Text(decimal.to_string().into()),
    }
}

/// Which built-in dot-commands db-cli documents itself, so `help_extra`
/// doesn't list them twice.
const DB_CLI_BUILTINS: &[&str] = &[
    ".help", ".quit", ".exit", ".mode", ".headers", ".color", ".timer",
];

impl ReplHandler for SqliteHandler {
    type Output = ReplOutput;

    fn execute(&mut self, input: &str) -> Result<ReplOutput, String> {
        let result = self.run_one_statement(input);
        // DDL may have changed what tab completion should offer.
        self.refresh_completion_schemas();
        result
    }

    fn format(&self, output: &ReplOutput, mode: OutputMode, headers: bool) -> String {
        let bytes = match output {
            ReplOutput::Nothing => return String::new(),
            ReplOutput::Text(rows) => {
                let mut out = Vec::new();
                for row in rows {
                    let rendered: Vec<Vec<u8>> =
                        row.iter().map(|s| s.clone().into_bytes()).collect();
                    // Writing into a Vec<u8> cannot fail.
                    write_list_row(&mut out, &rendered).ok();
                }
                out
            }
            ReplOutput::Rows { columns, rows } => {
                let local = match mode {
                    OutputMode::List => crate::mode::OutputMode::List,
                    OutputMode::Csv => crate::mode::OutputMode::Csv,
                    OutputMode::Column => crate::mode::OutputMode::Column,
                    OutputMode::Line => crate::mode::OutputMode::Line,
                    // db-cli's own additions have no byte-oriented renderer
                    // here; stringify the cells and let db-cli draw them.
                    OutputMode::Table | OutputMode::Json => {
                        let cells: Vec<Vec<String>> = rows
                            .iter()
                            .map(|r| r.iter().map(cell_string).collect())
                            .collect();
                        return db_cli::render(mode, columns, &cells, headers);
                    }
                };
                let mut out = Vec::new();
                print_rows(&mut out, local, headers, columns, rows).ok();
                out
            }
        };
        // The renderers terminate every line; db-cli's `println!` adds
        // the last newline back. Lossy only for non-UTF-8 blob bytes in
        // `list`/`csv` mode — a db-cli boundary (String, not bytes).
        let text = String::from_utf8_lossy(&bytes);
        text.strip_suffix('\n').unwrap_or(&text).to_string()
    }

    fn command(&mut self, name: &str, arg: &str) -> Option<Vec<String>> {
        if name.is_empty() {
            return None;
        }
        let arg = (!arg.is_empty()).then_some(arg);
        // `sqlite3`-style prefix matching (`.t` .. `.tables`); the engine
        // commands print to stdout themselves, so "handled, nothing more".
        if "tables".starts_with(name) {
            match list_table_and_view_names(self.engine.page_source(), self.engine.header(), arg) {
                Ok(names) => print_table_names(&names),
                Err(e) => eprintln!("Error: {e}"),
            }
        } else if "version".starts_with(name) {
            print_version();
        } else if "schema".starts_with(name) {
            print_schema(&self.engine.page_source(), self.engine.header(), arg);
        } else if "indices".starts_with(name) {
            print_indices(&self.engine.page_source(), self.engine.header(), arg);
        } else if "databases".starts_with(name) {
            print_databases(&self.db_path);
        } else if "dump".starts_with(name) {
            print_dump(&self.db_path, arg);
        } else {
            return None;
        }
        Some(Vec::new())
    }

    fn help_extra(&self) -> Vec<String> {
        HELP_ENTRIES
            .iter()
            .filter(|(cmd, _)| !DB_CLI_BUILTINS.iter().any(|b| cmd.starts_with(b)))
            .map(|(cmd, desc)| format!("{cmd:<20}{desc}"))
            .collect()
    }

    /// A `;` inside a string/blob literal never ends a statement early —
    /// this goes through the real tokenizer, not `str::ends_with(';')`.
    fn is_complete(&self, buffer: &str) -> bool {
        ends_with_semicolon(buffer)
    }

    /// `BEGIN; INSERT …;` on one line runs as two statements.
    fn statements(&self, buffer: &str) -> Vec<String> {
        split_statements(buffer)
    }

    fn error_line(&self, message: &str) -> String {
        format!("Error: {message}")
    }
}

/// Renders `v` the way `mode.rs` does for `column`/`line` display.
fn cell_string(v: &Value) -> String {
    let mut scratch = Vec::new();
    db_core::storage::row::format::write_query_value(&mut scratch, v);
    String::from_utf8_lossy(&scratch).into_owned()
}

pub fn run_repl(path: &Path) -> ExitCode {
    if let Err(e) = create_if_missing(path) {
        eprintln!("error: {}: {e}", path.display());
        return ExitCode::FAILURE;
    }
    let engine = match <RowEngine as Engine>::open(path) {
        Ok(engine) => engine,
        Err(e) => return fatal(path, &e),
    };
    let completion_schemas = Rc::new(RefCell::new(Vec::new()));
    let handler = SqliteHandler {
        engine,
        db_path: path.to_path_buf(),
        completion_schemas: Rc::clone(&completion_schemas),
    };
    handler.refresh_completion_schemas();

    let mut editor = Readline::new();
    editor.set_highlighter(SqlHighlighter);
    editor.set_completer(SchemaCompleter::new(completion_schemas));

    // `sqlite3` starts in `list` mode with headers off.
    let mut repl = Repl::new(handler);
    repl.set_mode(OutputMode::List);

    let history_file = db_cli::history_path("sqlite-rs");
    let opts = ReplOptions {
        prompt: "sqlite> ",
        continuation_prompt: "   ...> ",
        history_file: history_file.as_deref(),
    };
    match run_repl_with_editor(repl, editor, opts) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: reading input: {e}");
            ExitCode::FAILURE
        }
    }
}
