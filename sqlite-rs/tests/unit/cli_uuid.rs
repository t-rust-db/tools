// Copyright 2026 Schuberg Philis
// SPDX-License-Identifier: Apache-2.0
//! The binary registers the `uuid` functions (db-extensions#11).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::process::Command;

#[test]
fn query_has_the_uuid_functions() {
    let db = std::env::temp_dir().join(format!("sqlite-rs-uuid-{}.db", std::process::id()));
    std::fs::remove_file(&db).ok();
    let run = |args: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_sqlite-rs"))
            .args(args)
            .output()
            .expect("spawn sqlite-rs");
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    };
    let file = db.to_str().unwrap();
    run(&["exec", file, "CREATE TABLE t(id TEXT)"]);
    run(&["exec", file, "INSERT INTO t VALUES (uuid7())"]);
    let got = run(&[
        "query",
        file,
        "SELECT length(id), uuid7_time(id) > 0 FROM t",
    ]);
    std::fs::remove_file(&db).ok();
    assert_eq!(got.trim(), "36|1");
}
