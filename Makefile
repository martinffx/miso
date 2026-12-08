.PHONY: help test lint fmt run build build-dev storybook

help: ## Show available commands
	@awk 'BEGIN { FS = ":.*## " } /^[a-zA-Z_-]+:.*## / { printf "  make %-10s %s\n", $$1, $$2 }' $(MAKEFILE_LIST)

test: ## Run tests in the default (daemon) and in-process builds
	cargo test --locked
	cargo test --locked --no-default-features --lib

lint: ## Check formatting, file sizes and run strict Clippy
	cargo fmt --check
	./scripts/check-file-size.sh
	cargo clippy --all-targets --locked -- -D warnings
	cargo clippy --all-targets --no-default-features --locked -- -D warnings

fmt: ## Fix formatting
	cargo fmt

# `make run auth openrouter` forwards the words after `run` to miso.
# Use ARGS for flags make would parse itself: make run ARGS="--continue"
ifeq (run,$(firstword $(MAKECMDGOALS)))
  RUN_ARGS := $(wordlist 2,$(words $(MAKECMDGOALS)),$(MAKECMDGOALS))
  $(eval $(RUN_ARGS):;@:)
endif

run: ## Start Miso (extra words or ARGS="..." are passed to miso)
	cargo run --locked -- $(RUN_ARGS) $(ARGS)

build: ## Build Miso for production
	cargo build --release --locked

build-dev: ## Build Miso for local development
	cargo build --locked

storybook: ## Run the Storybook mock
	cd design/storybook && bun install && bun run storybook
