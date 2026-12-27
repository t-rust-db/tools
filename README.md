# tools

The command-line and TUI tools built on [db-core](https://github.com/t-rust-db/db-core),
in one Cargo workspace: one `Cargo.lock`, one db-core pin, one CI.

| Tool | What it is |
|---|---|
| [column-rs](column-rs/) | SQL over Parquet files (CLI) |
| [column-ingest](column-ingest/) | Pipe or follow events into a table directory (CLI) |
| [sqlite-rs](sqlite-rs/) | Binary-compatible SQLite replica (library + CLI) |
| [cypher-rs](cypher-rs/) | Cypher queries over a graph in a SQLite file (CLI, spike) |
| [loglume](loglume/) | Log viewer with SQL filtering (TUI) |
| [trigrep](trigrep/) | Trigram-indexed grep (`tg`) |
| [db-studio](db-studio/) | TUI database studio over .sqlite/.parquet/.log files |

Each tool keeps its own version, `CHANGELOG.md`, `Makefile` and README.

The workspace also holds [db-cli](db-cli/), the shared REPL/readline
library the CLIs are built on. It is a library, not a tool: it has no
binary to install.

[`scripts/gen_events.py`](scripts/gen_events.py) writes a seeded event
workload (sessions, events, transactions) as JSON Lines, to pipe into
`column-ingest`:

```sh
scripts/gen_events.py --sessions 1000 --e 3 --seed 1 | column-ingest events/
column-rs -c "SELECT event_id, COUNT(*) AS n FROM events GROUP BY event_id ORDER BY n DESC LIMIT 5" events/
```

## Install

```bash
cargo install --git https://github.com/t-rust-db/tools <tool>
```

## Develop

```bash
make build        # cargo build --workspace
make test         # each tool's `make test`
make lint         # each tool's `make lint`
make -C <tool> help
```

Every tool builds against one tagged db-core release from GitHub
(`[workspace.dependencies]` in `Cargo.toml`), never a local checkout. To
move to a new db-core release, bump the tag (and version) there and run
`cargo update -p db-core`.
