.DEFAULT_GOAL := help
.PHONY: help run build build-linux-x86_64 build-linux-aarch64 build-macos fmt lint test deny footprint check licenses docker up down logs clean

help: ## Print all targets and descriptions
	@grep -E '^[a-zA-Z0-9_-]+:.*## ' $(MAKEFILE_LIST) | awk 'BEGIN {FS = ":.*## "}; {printf "  %-20s %s\n", $$1, $$2}'

run: ## cargo run with a dev config (127.0.0.1, ./dev-data, debug logging)
	CATNAP_BIND=127.0.0.1:8787 CATNAP_DATA_DIR=./dev-data RUST_LOG=debug cargo run -- serve

build: ## Release build for the host platform
	cargo build --release

CROSS_CHECK = @command -v cross >/dev/null || { echo "cross not found; install with: cargo install cross --locked (needs Docker or Podman)"; exit 1; }

build-linux-x86_64: ## Static musl release build for Linux x86_64 via cross
	$(CROSS_CHECK)
	cross build --release --locked --target x86_64-unknown-linux-musl

build-linux-aarch64: ## Static musl release build for Linux aarch64 (Raspberry Pi) via cross
	$(CROSS_CHECK)
	cross build --release --locked --target aarch64-unknown-linux-musl

build-macos: ## Release build for aarch64-apple-darwin (Apple Silicon Macs only)
	@[ "$$(uname -s)" = Darwin ] && [ "$$(uname -m)" = arm64 ] || { echo "build-macos runs only on an Apple Silicon Mac (this is $$(uname -s) $$(uname -m))"; exit 1; }
	cargo build --release --locked --target aarch64-apple-darwin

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

DOCKER_CHECK = @command -v docker >/dev/null || { echo "docker not found; install Docker Engine or Docker Desktop"; exit 1; }

docker: ## docker build -t catnap:local . for the host architecture
	$(DOCKER_CHECK)
	docker build -t catnap:local .

up: ## docker compose up --build -d
	$(DOCKER_CHECK)
	docker compose up --build -d

down: ## docker compose down (the data volume is kept)
	$(DOCKER_CHECK)
	docker compose down

logs: ## docker compose logs -f catnap
	$(DOCKER_CHECK)
	docker compose logs -f catnap

clean: ## cargo clean and remove ./dev-data
	cargo clean
	rm -rf ./dev-data
