# Changelog

All notable changes to cypher-rs. Format follows [Keep a Changelog](https://keepachangelog.com/), versioning follows [SemVer](https://semver.org/).

## [Unreleased]

### Added

- Registers the `uuid` SQL functions; Cypher has no function calls yet, so queries cannot use them.

## [0.1.0] - 2026-12-27

### Added

- One-shot queries and a REPL over a graph in a SQLite file; `.schema init` creates the graph tables.
