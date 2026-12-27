//! The binary against files that `sqlite3` also reads and writes. Needs
//! `sqlite3` on `PATH`.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "test code fails fast"
)]

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

/// A scratch database, removed on drop.
struct Db(PathBuf);

impl Db {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("cypher-rs-{}-{name}.db", std::process::id()));
        std::fs::remove_file(&path).ok();
        Db(path)
    }
}

impl Drop for Db {
    fn drop(&mut self) {
        std::fs::remove_file(&self.0).ok();
    }
}

fn sqlite3(db: &Path, sql: &str) -> String {
    let out = Command::new("sqlite3").arg(db).arg(sql).output().unwrap();
    assert!(out.status.success(), "{}", text(&out.stderr));
    text(&out.stdout)
}

fn run(db: &Path, args: &[&str], input: &str) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_cypher-rs"))
        .arg(db)
        .args(args)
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
    child.wait_with_output().unwrap()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8(bytes.to_vec()).unwrap()
}

const DATA: &str = "INSERT INTO node VALUES (1, 'Server', 'web'), (2, 'Server', 'db;1');
                    INSERT INTO edge(src, dst, kind) VALUES (1, 2, 'CALLS');";
const QUERY: &str = "MATCH (a {name: 'web'})-[e]->(b) RETURN type(e), b.name";

#[test]
fn init_then_query_what_sqlite3_wrote() {
    let db = Db::new("new");
    assert!(run(&db.0, &[".schema init"], "").status.success());
    sqlite3(&db.0, DATA);
    assert_eq!(sqlite3(&db.0, "PRAGMA integrity_check"), "ok\n");

    let out = run(&db.0, &["--mode", "list", QUERY], "");
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert_eq!(text(&out.stdout), "CALLS|db;1\n");

    let piped = format!("{QUERY};\nMATCH (n {{name: 'db;1'}})\nRETURN n.id;\n");
    let out = run(&db.0, &["--mode", "list"], &piped);
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert_eq!(text(&out.stdout), "CALLS|db;1\n2\n");
}

#[test]
fn init_adds_the_tables_to_a_database_once() {
    let db = Db::new("existing");
    sqlite3(
        &db.0,
        "CREATE TABLE other(x); INSERT INTO other VALUES (7);",
    );
    assert!(run(&db.0, &[], ".schema init\n").status.success());
    assert_eq!(sqlite3(&db.0, "SELECT x FROM other"), "7\n");
    assert_eq!(sqlite3(&db.0, "SELECT COUNT(*) FROM edge"), "0\n");

    let again = run(&db.0, &[".schema init"], "");
    assert!(!again.status.success());
    assert_eq!(sqlite3(&db.0, "PRAGMA integrity_check"), "ok\n");
}

#[test]
fn a_failed_init_changes_nothing() {
    let db = Db::new("half");
    sqlite3(&db.0, "CREATE TABLE edge(x);");
    assert!(!run(&db.0, &[".schema init"], "").status.success());
    assert_eq!(
        sqlite3(&db.0, "SELECT name FROM sqlite_master WHERE type = 'table'"),
        "edge\n"
    );
}

#[test]
fn errors_fail_and_a_query_creates_no_file() {
    let db = Db::new("absent");
    let out = run(&db.0, &[QUERY], "");
    assert!(!out.status.success());
    assert!(text(&out.stderr).contains("no database"));
    assert!(!db.0.exists());

    assert!(run(&db.0, &[".schema init"], "").status.success());
    let out = run(&db.0, &["CREATE (n)"], "");
    assert!(!out.status.success());
    assert!(text(&out.stderr).contains("error"));
}
