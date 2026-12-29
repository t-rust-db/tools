# tools workspace: each tool keeps its own Makefile; these targets run them all.

MEMBERS := db-cli column-rs column-ingest sqlite-rs loglume trigrep db-studio cypher-rs

.DEFAULT_GOAL := help

.PHONY: help version build test lint e2e

help: ## Show this help
	@awk 'BEGIN {FS = ":.*?## "} /^##@ / { printf "\n%s\n", substr($$0, 5) } /^[a-zA-Z0-9_-]+:.*?## / { printf "  \033[36m%-12s\033[0m %s\n", $$1, $$2 }' $(MAKEFILE_LIST)
	@echo
	@echo "  Per tool: make -C <tool> help   ($(MEMBERS))"

version: ## Show the version of every tool and the db-core it builds on
	@core=$$(sed -n 's/^db-core *=.*version *= *"\([^"]*\)".*/\1/p' Cargo.toml); \
	for m in $(MEMBERS); do \
	  dep=; if grep -q '^db-core *=' $$m/Cargo.toml; then dep="db-core $$core"; fi; \
	  awk -v m="$$m" -v dep="$$dep" -F'"' '/^version *=/ { printf "  %-14s %-9s %s\n", m, $$2, dep; exit }' $$m/Cargo.toml; \
	done

build: ## Build every tool
	cargo build --workspace

test: ## Run each tool's `make test`
	@set -e; for m in $(MEMBERS); do echo "== $$m"; $(MAKE) -C $$m test; done

lint: ## Run each tool's `make lint`
	@set -e; for m in $(MEMBERS); do echo "== $$m"; $(MAKE) -C $$m lint; done

##@ End-to-end
e2e: ## Ingest and query, checked against DuckDB
	python3 -m unittest scripts/test_gen_events.py
	cargo build --release -p column-ingest -p column-rs
	python3 scripts/e2e.py --bin target/release
