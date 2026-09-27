.PHONY: help test lint fmt run build build-dev

help: ## Show available commands
	@awk 'BEGIN { FS = ":.*## " } /^[a-zA-Z_-]+:.*## / { printf "  make %-10s %s\n", $$1, $$2 }' $(MAKEFILE_LIST)

test: ## Run all tests
	cargo test --locked

lint: ## Check formatting and run strict Clippy
	cargo fmt --check
	cargo clippy --all-targets --all-features --locked -- -D warnings

fmt: ## Fix formatting
	cargo fmt

run: ## Start Miso
	cargo run --locked

build: ## Build Miso for production
	cargo build --release --locked

build-dev: ## Build Miso for local development
	cargo build --locked
