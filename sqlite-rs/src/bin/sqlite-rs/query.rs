// Copyright 2026 Schuberg Philis
// SPDX-License-Identifier: Apache-2.0
//! `query [-csv] [-explain] <file> "<SQL>"`: parse -> resolve the `FROM`
//! table's schema -> compile -> execute -> render, read-only, through
//! the same `dump::open` (safe-reader locking, WAL-pending visible,
//! hot-journal refusal) `dump`/`export` use. `-explain` prints the
//! compiled bytecode (spec 009 Requirement 10) instead of running it;
//! `-csv` switches row rendering to CSV — matching plain
//! `sqlite3 file "sql"`, neither mode prints a header row.

use db_core::engine::row::program;
use std::io::{self, Write};
use std::path::Path;
use std::process::ExitCode;
use std::rc::Rc;

use db_core::codegen::row::dispatch::{compile_select_statement, explain_select_statement};
use db_core::codegen::row::{compile_delete_with_catalog, compile_update_with_catalog, EqpRow};
use db_core::engine::row::dump;
use db_core::parser::ast::{Delete, ExplainBody, Select, Update};
use db_core::parser::row::{parse_explain, parse_select, ParseOutcome};
use db_core::storage::row::btree::TableCursor;
use db_core::storage::row::format::{write_csv_value, write_query_value};
use db_core::storage::row::schema::{read_schema, read_views, TableSchema, ViewSchema};
use db_core::storage::row::vfs::{PageSource, UnixVfs};
use db_core::vm::row::{explain, Program};

use crate::common::{fatal, CSV_ROW_TERMINATOR};
use crate::pragma_query::{execute_pragma_query, parse_pragma_query};

/// What [`compile_select_program`] produced: either `EXPLAIN QUERY
/// PLAN`'s rows (nothing further to compile — there's no bytecode to
/// run or `-explain`) or an ordinary compiled `Program`.
pub(crate) enum SelectOutcome {
    Eqp(Vec<EqpRow>),
    Program(Program),
}

/// Parses (already done by the caller — `select`/`eqp_mode` come from
/// `parse_select`/`parse_explain`), resolves every table `select`
/// touches against `schemas`, and compiles it: FROM-less (#260),
/// single-table, joined (#237), or `UNION ALL` compound (#240),
/// whichever `select`'s shape calls for. Shared by `run_query` (a
/// fresh read-only `Pager` per invocation) and the REPL (#365, one
/// shared read/write `Pager` per session) — both need exactly this
/// parse-resolve-compile pipeline, just against a different
/// `PageSource`.
pub(crate) fn compile_select_program(
    select: &Select,
    eqp_mode: bool,
    schemas: &[TableSchema],
    views: &[ViewSchema],
    stats_by_table: &std::collections::HashMap<String, db_core::codegen::row::planner::Stats>,
) -> Result<SelectOutcome, String> {
    // db-core's dispatcher, not a copy of it: it also opens `WITHOUT
    // ROWID` tables with index cursors, which the copy here did not.
    if eqp_mode {
        if select.from.is_none() {
            return Err("EXPLAIN QUERY PLAN requires a FROM clause".to_string());
        }
        return explain_select_statement(select, schemas, views, stats_by_table)
            .map(SelectOutcome::Eqp)
            .map_err(|e| e.to_string());
    }
    compile_select_statement(select, schemas, views, stats_by_table)
        .map(SelectOutcome::Program)
        .map_err(|e| e.to_string())
}

pub fn run_query(raw_args: Vec<String>) -> ExitCode {
    let mut csv = false;
    let mut explain_flag = false;
    let mut positional = Vec::new();
    for arg in raw_args {
        match arg.as_str() {
            "-csv" => csv = true,
            "-explain" => explain_flag = true,
            _ => positional.push(arg),
        }
    }
    let mut positional = positional.into_iter();
    let (Some(path), Some(sql)) = (positional.next(), positional.next()) else {
        return crate::common::usage_error("query [-csv] [-explain] <file> \"<SQL>\"");
    };
    let path = Path::new(&path);

    // #489: the 9 read-only introspection pragmas (`table_info`,
    // `table_list`, `index_list`, `index_info`, `database_list`,
    // `schema_version`, `user_version`, `page_size`, `page_count`) are
    // recognized by a hand-rolled parser entirely separate from
    // `parse_select`/`parse_explain` — checked first so a `PRAGMA`
    // statement never gets fed into either. A `PRAGMA` that isn't one
    // of these 9 (e.g. `journal_mode`, the `#388` write-pragma path)
    // falls through unrecognized here and hits the ordinary
    // `parse_select` error path below, same as before this existed.
    if let Some(pragma) = parse_pragma_query(&sql) {
        return run_pragma_query(path, &pragma);
    }

    // #243: `EXPLAIN QUERY PLAN <select>` is parsed by a dedicated entry
    // point (`parse_explain`, grammar V4) rather than `parse_select` —
    // only checked when the statement actually starts with `EXPLAIN`,
    // so an ordinary `SELECT` never pays for the extra parse attempt.
    let starts_with_explain = sql
        .trim_start()
        .get(..7)
        .is_some_and(|head| head.eq_ignore_ascii_case("explain"));
    let (select, eqp_mode) = if starts_with_explain {
        match parse_explain(&sql) {
            ParseOutcome::Accepted(explain) => {
                // #538: bare `EXPLAIN` (query_plan == false) renders as
                // an opcode/bytecode listing — the same rendering the
                // `-explain` CLI flag already produces — rather than
                // running the query, so it forces `explain_flag` on for
                // this invocation regardless of whether `-explain` was
                // passed.
                if !explain.query_plan {
                    explain_flag = true;
                }
                // sqlite-rs#63: db-core#524 widened `Explain`'s wrapped
                // statement to `ExplainBody::{Select,Update,Delete}` so
                // `EXPLAIN UPDATE`/`EXPLAIN DELETE` parse; the `Update`/
                // `Delete` arms are handled by their own compile-and-
                // print path (`run_explain_write`) since they don't fit
                // this function's read-only `Select`/`compile_select_program`
                // pipeline at all — never routed through `execute_with_db`,
                // since `query` never writes.
                match explain.body {
                    ExplainBody::Select(select) => (*select, explain.query_plan),
                    ExplainBody::Update(update) => {
                        return run_explain_write(
                            path,
                            WriteStmt::Update(*update),
                            explain.query_plan,
                        );
                    }
                    ExplainBody::Delete(delete) => {
                        return run_explain_write(
                            path,
                            WriteStmt::Delete(*delete),
                            explain.query_plan,
                        );
                    }
                }
            }
            ParseOutcome::Unsupported { message, span } => {
                return fatal(
                    path,
                    &format!(
                        "not yet supported (line {}, column {}): {message}",
                        span.line, span.column
                    ),
                );
            }
            ParseOutcome::Invalid { message, span } => {
                return fatal(
                    path,
                    &format!(
                        "syntax error (line {}, column {}): {message}",
                        span.line, span.column
                    ),
                );
            }
        }
    } else {
        match parse_select(&sql) {
            ParseOutcome::Accepted(select) => (*select, false),
            ParseOutcome::Unsupported { message, span } => {
                return fatal(
                    path,
                    &format!(
                        "not yet supported (line {}, column {}): {message}",
                        span.line, span.column
                    ),
                );
            }
            ParseOutcome::Invalid { message, span } => {
                return fatal(
                    path,
                    &format!(
                        "syntax error (line {}, column {}): {message}",
                        span.line, span.column
                    ),
                );
            }
        }
    };
    let (header, pager) = match dump::open(&UnixVfs, path) {
        Ok(v) => v,
        Err(e) => return fatal(path, &e),
    };
    let source: Rc<dyn PageSource> = Rc::new(pager);

    let mut schema_cursor = TableCursor::new(Rc::clone(&source), &header, 1);
    let schemas = match read_schema(&mut schema_cursor, header.text_encoding) {
        Ok(s) => s,
        Err(e) => return fatal(path, &e),
    };
    let mut view_cursor = TableCursor::new(Rc::clone(&source), &header, 1);
    let views = match read_views(&mut view_cursor, header.text_encoding) {
        Ok(v) => v,
        Err(e) => return fatal(path, &e),
    };
    let stats_by_table = db_core::engine::row::stats::load_stats(&*source, &header, &schemas);

    match compile_select_program(&select, eqp_mode, &schemas, &views, &stats_by_table) {
        Ok(SelectOutcome::Eqp(rows)) => {
            for row in rows {
                println!("{}|{}|{}|{}", row.id, row.parent, row.notused, row.detail);
            }
            ExitCode::SUCCESS
        }
        Ok(SelectOutcome::Program(program)) => {
            finish_query(path, &program, source, header, explain_flag, csv)
        }
        Err(e) => fatal(path, &e),
    }
}

/// The opcode/bytecode listing `-explain` and bare `EXPLAIN` both print,
/// factored out so [`run_explain_write`] (which never has rows to run,
/// only bytecode to print) can share it with [`finish_query`].
fn print_bytecode(program: &Program) {
    for row in explain(program) {
        println!(
            "{}|{}|{}|{}|{}|{}|{}|{}",
            row.addr, row.opcode, row.p1, row.p2, row.p3, row.p4, row.p5, row.comment
        );
    }
}

/// The write statement an `EXPLAIN` wraps, for [`run_explain_write`].
enum WriteStmt {
    Update(Update),
    Delete(Delete),
}

/// `EXPLAIN UPDATE ...` / `EXPLAIN DELETE ...` (db-core#524 widened the
/// parser; this CLI wiring is sqlite-rs#63): compiles `stmt` and prints
/// its bytecode via the same rendering `-explain`/bare `EXPLAIN SELECT`
/// use. Never executes it — `query` is a read-only surface (`exec` is
/// the write path) — so unlike [`finish_query`] there is no "run it"
/// fallback; `query_plan` (`EXPLAIN QUERY PLAN UPDATE/DELETE`) is
/// rejected outright, since EQP is join-planner output over a
/// `SELECT`'s FROM/JOIN shape and has no equivalent for a write
/// statement, matching db-core's own `compile_statement` dispatch.
fn run_explain_write(path: &Path, stmt: WriteStmt, query_plan: bool) -> ExitCode {
    if query_plan {
        return fatal(
            path,
            &"EXPLAIN QUERY PLAN over UPDATE/DELETE is not supported",
        );
    }

    let (header, pager) = match dump::open(&UnixVfs, path) {
        Ok(v) => v,
        Err(e) => return fatal(path, &e),
    };
    let source: Rc<dyn PageSource> = Rc::new(pager);
    let mut schema_cursor = TableCursor::new(Rc::clone(&source), &header, 1);
    let schemas = match read_schema(&mut schema_cursor, header.text_encoding) {
        Ok(s) => s,
        Err(e) => return fatal(path, &e),
    };

    let find_schema = |name: &str| -> Result<&TableSchema, ExitCode> {
        schemas
            .iter()
            .find(|s| s.name.eq_ignore_ascii_case(name))
            .ok_or_else(|| fatal(path, &format!("no such table: {name}")))
    };

    let program = match &stmt {
        WriteStmt::Update(update) => find_schema(&update.table).and_then(|schema| {
            compile_update_with_catalog(update, schema, &schemas).map_err(|e| fatal(path, &e))
        }),
        WriteStmt::Delete(delete) => find_schema(&delete.table).and_then(|schema| {
            compile_delete_with_catalog(delete, schema, &schemas).map_err(|e| fatal(path, &e))
        }),
    };
    let program = match program {
        Ok(p) => p,
        Err(exit_code) => return exit_code,
    };

    print_bytecode(&program);
    ExitCode::SUCCESS
}

/// `EXPLAIN`-render-or-execute-and-print tail shared by every `run_query`
/// codegen path (single-table, joined, compound, and #260's FROM-less).
fn finish_query(
    path: &Path,
    program: &db_core::vm::row::Program,
    source: Rc<dyn PageSource>,
    header: db_core::storage::row::header::DatabaseHeader,
    explain_flag: bool,
    csv: bool,
) -> ExitCode {
    if explain_flag {
        print_bytecode(program);
        return ExitCode::SUCCESS;
    }

    let rows = match program::read(program, source, header) {
        Ok(r) => r,
        Err(e) => return fatal(path, &e),
    };

    let mut stdout = io::BufWriter::new(io::stdout().lock());
    // #591: one buffer reused across every row instead of a fresh
    // `Vec`/`String` (plus a `join`) per row.
    let mut line = String::new();
    let mut list_buf: Vec<u8> = Vec::new();
    for row in &rows {
        if csv {
            line.clear();
            for (i, v) in row.iter().enumerate() {
                if i > 0 {
                    line.push(',');
                }
                write_csv_value(&mut line, v);
            }
            line.push_str(CSV_ROW_TERMINATOR);
            if let Err(e) = stdout.write_all(line.as_bytes()) {
                return fatal(path, &e);
            }
        } else {
            // `-list` mode: raw blob bytes may not be valid UTF-8, so this
            // writes bytes directly rather than going through `String`.
            list_buf.clear();
            for (i, v) in row.iter().enumerate() {
                if i > 0 {
                    list_buf.push(b'|');
                }
                write_query_value(&mut list_buf, v);
            }
            list_buf.push(b'\n');
            if let Err(e) = stdout.write_all(&list_buf) {
                return fatal(path, &e);
            }
        }
    }
    if let Err(e) = stdout.flush() {
        return fatal(path, &e);
    }
    ExitCode::SUCCESS
}

/// Opens `path` fresh (a one-shot `query` invocation has no shared
/// session `Pager`, unlike the repl's), loads schemas/views/header, and
/// executes an already-recognized introspection `PRAGMA` end to end —
/// used only by `run_query`. `repl.rs` loads schemas/views/header
/// itself each statement (its existing per-statement pattern) and
/// calls [`execute_pragma_query`] directly against its session's
/// already-open shared `Pager`, reusing the same execution/rendering
/// logic without this fresh-open step.
fn run_pragma_query(path: &Path, pragma: &crate::pragma_query::PragmaQuery) -> ExitCode {
    let (header, pager) = match dump::open(&UnixVfs, path) {
        Ok(v) => v,
        Err(e) => return fatal(path, &e),
    };
    let source: Rc<dyn PageSource> = Rc::new(pager);
    let mut schema_cursor = TableCursor::new(Rc::clone(&source), &header, 1);
    let schemas = match read_schema(&mut schema_cursor, header.text_encoding) {
        Ok(s) => s,
        Err(e) => return fatal(path, &e),
    };
    let mut view_cursor = TableCursor::new(Rc::clone(&source), &header, 1);
    let views = match read_views(&mut view_cursor, header.text_encoding) {
        Ok(v) => v,
        Err(e) => return fatal(path, &e),
    };
    print_pragma_rows(path, pragma, &schemas, &views, &header)
}

/// Executes `pragma` against already-loaded `schemas`/`views`/`header`
/// and prints its rows pipe-delimited via [`write_list_row`], the same
/// rendering `SelectOutcome::Eqp` and ordinary query rows use.
pub(crate) fn print_pragma_rows(
    path: &Path,
    pragma: &crate::pragma_query::PragmaQuery,
    schemas: &[TableSchema],
    views: &[ViewSchema],
    header: &db_core::storage::row::header::DatabaseHeader,
) -> ExitCode {
    match execute_pragma_query(pragma, schemas, views, header, path) {
        Ok(rows) => {
            let mut stdout = io::BufWriter::new(io::stdout().lock());
            for row in rows {
                let rendered: Vec<Vec<u8>> = row.into_iter().map(String::into_bytes).collect();
                if let Err(e) = write_list_row(&mut stdout, &rendered) {
                    return fatal(path, &e);
                }
            }
            if let Err(e) = stdout.flush() {
                return fatal(path, &e);
            }
            ExitCode::SUCCESS
        }
        Err(e) => fatal(path, &e),
    }
}

pub(crate) fn write_list_row(out: &mut impl Write, values: &[Vec<u8>]) -> io::Result<()> {
    for (i, v) in values.iter().enumerate() {
        if i > 0 {
            out.write_all(b"|")?;
        }
        out.write_all(v)?;
    }
    out.write_all(b"\n")
}
