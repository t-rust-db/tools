// Copyright 2026 Schuberg Philis
// SPDX-License-Identifier: Apache-2.0
#![allow(clippy::unwrap_used, clippy::panic)]

//! `exec` enforces foreign keys once a script turns them on, and `query`
//! reads `WITHOUT ROWID` tables. `sqlite3` builds each file, since
//! `sqlite-rs` cannot create a `WITHOUT ROWID` table.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const CLI: &str = env!("CARGO_BIN_EXE_sqlite-rs");

const SCHEMA: &str = "CREATE TABLE node(id INTEGER PRIMARY KEY);
    CREATE TABLE edge(
        src INTEGER REFERENCES node ON DELETE CASCADE,
        dst INTEGER REFERENCES node ON DELETE CASCADE,
        PRIMARY KEY(src, dst)) WITHOUT ROWID;
    INSERT INTO node VALUES (1), (2), (3);
    INSERT INTO edge VALUES (1, 2), (2, 3), (1, 3);";

/// A file holding [`SCHEMA`]; `None` when `sqlite3` is not installed.
fn seeded_db(label: &str) -> Option<PathBuf> {
    let dir = std::env::temp_dir().join(format!("sqlite-rs-fk-{label}-{}", std::process::id()));
    std::fs::remove_dir_all(&dir).ok();
    std::fs::create_dir_all(&dir).unwrap();
    let db = dir.join("scratch.db");
    let seeded = Command::new("sqlite3").arg(&db).arg(SCHEMA).status().ok()?;
    assert!(seeded.success());
    Some(db)
}

fn run(command: &str, db: &Path, sql: &str) -> Output {
    Command::new(CLI)
        .arg(command)
        .arg(db)
        .arg(sql)
        .output()
        .unwrap_or_else(|e| panic!("running {CLI} {command}: {e}"))
}

fn stdout(command: &str, db: &Path, sql: &str) -> String {
    let out = run(command, db, sql);
    assert!(out.status.success(), "{sql}: {out:?}");
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn exec_enforces_and_acts_once_foreign_keys_are_on() {
    let Some(db) = seeded_db("on") else {
        return;
    };

    let out = run(
        "exec",
        &db,
        "PRAGMA foreign_keys = ON; INSERT INTO edge VALUES (1, 9)",
    );
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("FOREIGN KEY constraint failed"), "{err}");

    stdout(
        "exec",
        &db,
        "PRAGMA foreign_keys = ON; DELETE FROM node WHERE id = 2",
    );
    assert_eq!(stdout("query", &db, "SELECT src, dst FROM edge"), "1|3\n");
}

#[test]
fn exec_leaves_foreign_keys_off_by_default_and_prints_the_check() {
    let Some(db) = seeded_db("off") else {
        return;
    };
    stdout("exec", &db, "INSERT INTO edge VALUES (1, 9)");
    assert_eq!(
        stdout("exec", &db, "PRAGMA foreign_key_check"),
        "edge||node|0\n"
    );
}

#[test]
fn repl_creates_a_missing_database() {
    let dir = std::env::temp_dir().join(format!("sqlite-rs-repl-new-{}", std::process::id()));
    std::fs::remove_dir_all(&dir).ok();
    std::fs::create_dir_all(&dir).unwrap();
    let db = dir.join("new.db");

    // A closed stdin ends the shell at once; `HOME` keeps its history out
    // of the real one.
    let out = Command::new(CLI)
        .arg("repl")
        .arg(&db)
        .env("HOME", &dir)
        .env_remove("XDG_STATE_HOME")
        .env_remove("XDG_DATA_HOME")
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();

    assert!(out.status.success(), "{out:?}");
    // One empty page, which the other subcommands accept.
    assert_eq!(std::fs::metadata(&db).unwrap().len(), 4096);
    stdout("exec", &db, "CREATE TABLE t(a); INSERT INTO t VALUES (1)");
    assert_eq!(stdout("query", &db, "SELECT a FROM t"), "1\n");
    std::fs::remove_dir_all(&dir).ok();
}

/// The shell's session keeps `PRAGMA foreign_keys`, and `.schema` and
/// `.tables` see what the open transaction has created.
#[test]
fn repl_enforces_foreign_keys_and_reads_the_open_transaction() {
    use std::io::Write;

    let dir = std::env::temp_dir().join(format!("sqlite-rs-repl-fk-{}", std::process::id()));
    std::fs::remove_dir_all(&dir).ok();
    std::fs::create_dir_all(&dir).unwrap();
    let db = dir.join("new.db");

    let mut shell = Command::new(CLI)
        .arg("repl")
        .arg(&db)
        .env("HOME", &dir)
        .env_remove("XDG_STATE_HOME")
        .env_remove("XDG_DATA_HOME")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    shell
        .stdin
        .take()
        .unwrap()
        .write_all(
            b"PRAGMA foreign_keys = ON;\n\
              PRAGMA foreign_keys;\n\
              BEGIN;\n\
              CREATE TABLE node(id INTEGER PRIMARY KEY);\n\
              CREATE TABLE edge(src INTEGER REFERENCES node);\n\
              .tables\n\
              INSERT INTO edge VALUES (9);\n\
              INSERT INTO node VALUES (1);\n\
              INSERT INTO edge VALUES (1);\n\
              COMMIT;\n\
              SELECT src FROM edge;\n",
        )
        .unwrap();
    let out = shell.wait_with_output().unwrap();

    let printed = String::from_utf8_lossy(&out.stdout);
    let errors = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        errors.trim(),
        "Error: FOREIGN KEY constraint failed",
        "{out:?}"
    );
    let lines: Vec<&str> = printed.lines().map(str::trim_end).collect();
    assert_eq!(lines.first(), Some(&"1"), "{printed}");
    assert!(
        lines
            .iter()
            .any(|l| l.contains("edge") && l.contains("node")),
        "{printed}"
    );
    assert_eq!(lines.last(), Some(&"1"), "{printed}");
    std::fs::remove_dir_all(&dir).ok();
}
