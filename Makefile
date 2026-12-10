.DEFAULT_GOAL := help
.PHONY: help run build fmt lint test deny footprint check licenses clean

help: ## Print all targets and descriptions
	@grep -E '^[a-zA-Z_-]+:.*## ' $(MAKEFILE_LIST) | awk 'BEGIN {FS = ":.*## "}; {printf "  %-12s %s\n", $$1, $$2}'

run: ## cargo run with a dev config (127.0.0.1, ./dev-data, debug logging)
	CATNAP_BIND=127.0.0.1:8787 CATNAP_DATA_DIR=./dev-data RUST_LOG=debug cargo run -- serve

build: ## Release build for the host platform
	cargo build --release

fmt: ## cargo fmt (writes changes)
	cargo fmt

lint: ## cargo fmt --check and clippy -D warnings
	cargo fmt --check
	cargo clippy --all-targets -- -D warnings

test: ## cargo test --all-targets
	cargo test --all-targets

deny: ## cargo deny check (licenses, advisories, bans, sources)
	@command -v cargo-deny >/dev/null || { echo "cargo-deny not found; install with: cargo install cargo-deny --locked"; exit 1; }
	cargo deny check

footprint: ## Fail if idle RSS with the fixture exceeds FOOTPRINT_MAX_MB (default 30)
	scripts/footprint.sh

check: ## lint, test, deny, footprint (the gate before merging to main)
	$(MAKE) lint
	$(MAKE) test
	$(MAKE) deny
	$(MAKE) footprint

licenses: ## Regenerate the crate section of THIRD_PARTY.md (needs cargo-about)
	scripts/licenses.sh

clean: ## cargo clean and remove ./dev-data
	cargo clean
	rm -rf ./dev-data
