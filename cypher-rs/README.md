# cypher-rs

Cypher queries over a graph held in an ordinary SQLite file. A thin shell
over the [`cypher`](https://github.com/t-rust-db/db-extensions/tree/main/cypher)
spike, which compiles each query to db-core row VM opcodes. Its README lists
the supported subset.

```sh
cargo install --git https://github.com/t-rust-db/tools cypher-rs

cypher-rs graph.db ".schema init"      # new graph tables: node, edge
sqlite3 graph.db "INSERT INTO node VALUES (1, 'Server', 'web'), (2, 'Server', 'db');
                  INSERT INTO edge(src, dst, kind) VALUES (1, 2, 'CALLS');"
cypher-rs graph.db "MATCH (a {name: 'web'})-[e]->(b) RETURN type(e), b.name"
cypher-rs graph.db                     # REPL: end each query with ';'
```

`.schema` prints the table definitions. `--mode` takes `table` (default),
`list`, `column`, `line`, `csv` or `json`; `--headers` adds the header row to
`list`, `column` and `csv`.

Queries only read. `.schema init` is the one thing cypher-rs writes: load and
change data with `sqlite-rs` or `sqlite3`. Each query opens the file anew, so
a running REPL sees those changes.
