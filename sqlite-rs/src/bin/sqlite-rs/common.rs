// Copyright 2026 Schuberg Philis
// SPDX-License-Identifier: Apache-2.0
//! Small helpers shared by every subcommand module: exit-code plumbing
//! and the CSV row terminator convention.

use std::path::Path;
use std::process::ExitCode;

use db_core::storage::row::header::{DatabaseHeader, DEFAULT_PAGE_SIZE};
use db_core::storage::row::vfs::{UnixVfs, Vfs, VfsError};

/// `sqlite3`'s `-csv` mode terminates every row — header included — with
/// CRLF, per RFC 4180, and `export` matches it so its output is
/// byte-identical to the oracle's. This is purely a CLI output-layer
/// convention: SQLite's storage engine is line-ending agnostic (TEXT and
/// BLOB bytes are stored and returned verbatim), so this terminator is
/// only ever *appended between* values and never rewrites a value's own
/// embedded CR/LF bytes.
///
/// Note `-list` mode (what `dump` emits) uses a bare LF instead — the two
/// modes genuinely differ, verified against the pinned oracle.
pub const CSV_ROW_TERMINATOR: &str = "\r\n";

/// Gives `path` an empty database's page 1 when there is no file yet, so
/// `exec` and `repl` can start on a new name, as `sqlite3` does. The read
/// subcommands do not call this: a missing file is an error there.
pub fn create_if_missing(path: &Path) -> Result<(), VfsError> {
    if matches!(UnixVfs.exists(path), Ok(true)) {
        return Ok(());
    }
    let file = UnixVfs.create_or_open_write(path)?;
    file.write_at(&DatabaseHeader::new_empty_page1(DEFAULT_PAGE_SIZE), 0)?;
    Ok(())
}

pub fn usage_error(expected: &str) -> ExitCode {
    eprintln!("usage: sqlite-rs {expected}");
    ExitCode::from(2)
}

/// `--help`/`-h`: the same usage line as [`usage_error`]'s top-level
/// form, but requested rather than provoked — stdout, exit 0 (what
/// `sqlite3 --help` does, and what `make smoke` checks).
pub fn usage(expected: &str) -> ExitCode {
    println!("usage: sqlite-rs {expected}");
    ExitCode::SUCCESS
}

pub fn fatal(path: &Path, e: &impl std::fmt::Display) -> ExitCode {
    eprintln!("error: {}: {e}", path.display());
    ExitCode::FAILURE
}

/// `dump`/`export` still print/write everything they successfully read
/// even when some tables were gracefully skipped — but a caller checking
/// only the exit code needs a way to detect that the output is partial.
pub fn degraded_exit_code(clean: bool) -> ExitCode {
    if clean {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    }
}
