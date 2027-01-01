// Copyright 2026 Schuberg Philis
// SPDX-License-Identifier: Apache-2.0
//! The `sqlite-rs` command line: a binary-compatible Rust replication of
//! SQLite. The engine is `db_core`; this crate holds the CLI under
//! `src/bin/sqlite-rs` and the tests that compare it with the pinned
//! `sqlite3`.
//!
//! The library target exports nothing. Depend on `db_core` directly.
#![deny(unsafe_code)]
#![warn(missing_docs)]
