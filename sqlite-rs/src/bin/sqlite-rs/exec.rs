// Copyright 2026 Schuberg Philis
// SPDX-License-Identifier: Apache-2.0
//! `exec <file> "<SQL>"`: runs one or more `;`-separated statements
//! (INSERT/UPDATE/DELETE/CREATE TABLE/DROP TABLE/CREATE INDEX/DROP
//! INDEX/BEGIN/COMMIT/ROLLBACK) against a writable `Pager` (#215's
//! write-path CLI surface, extended by #358/#360 to a multi-statement
//! session), run statement by statement on one [`RowEngine`], so
//! `BEGIN`/a write/`COMMIT` and `PRAGMA foreign_keys` hold across them.
//! Matches stock `sqlite3`'s CLI behavior of printing nothing on success
//! for a bare DML/DDL statement (no `.echo`/`-changes` flag requested).
//!
//! Not a REPL (an explicit non-goal, see the module doc on `main.rs`):
//! one process invocation, one `-e`-style script string, exactly like
//! `sqlite3 <file> "<sql>"` itself. Stops at the first failing
//! statement rather than continuing past it — simpler than stock
//! `sqlite3`'s default (continue past errors, exit non-zero if any
//! failed), and fine for a scripted/CI caller that wants to know
//! exactly where a script broke.

use std::io;
use std::path::Path;
use std::process::ExitCode;

use db_core::engine::row::RowEngine;
use db_core::engine::{Cell, Engine};
use db_core::parser::row::split_statements;

use crate::common::{create_if_missing, fatal};
use crate::query::write_list_row;

pub fn run_exec(path: &Path, sql: &str) -> ExitCode {
    // The script's first statement may be the `CREATE TABLE` that gives
    // the target file its very first byte.
    if let Err(e) = create_if_missing(path) {
        return fatal(path, &e);
    }

    // `RowEngine` rather than a bare `Pager`: foreign keys are enforced
    // there, and `PRAGMA foreign_keys` is a property of its session. One
    // engine for the whole script carries that, and an open transaction,
    // from statement to statement.
    let mut engine = match <RowEngine as Engine>::open(path) {
        Ok(engine) => engine,
        Err(e) => return fatal(path, &e),
    };
    let mut stdout = io::stdout().lock();
    for stmt in split_statements(sql) {
        // `exec` is the write path: a read statement belongs to `query`.
        if is_read_statement(&stmt) {
            return fatal(
                path,
                &format!("exec does not run read statements; use `sqlite-rs query` for {stmt:?}"),
            );
        }
        let result = match engine.run_query(&stmt) {
            Ok(result) => result,
            Err(e) => return fatal(path, &e),
        };
        // What a pragma answers (`PRAGMA foreign_key_check`), as `sqlite3`
        // prints it.
        for row in result.rows {
            let cells: Vec<Vec<u8>> = row.iter().map(cell_bytes).collect();
            if let Err(e) = write_list_row(&mut stdout, &cells) {
                return fatal(path, &e);
            }
        }
    }

    ExitCode::SUCCESS
}

fn cell_bytes(cell: &Cell) -> Vec<u8> {
    match cell {
        Cell::Null => Vec::new(),
        other => other.to_string().into_bytes(),
    }
}

/// Whether `stmt` reads rows, which is `query`'s job.
fn is_read_statement(stmt: &str) -> bool {
    let head = stmt
        .split_whitespace()
        .next()
        .map(str::to_ascii_uppercase)
        .unwrap_or_default();
    matches!(head.as_str(), "SELECT" | "WITH" | "EXPLAIN")
}
