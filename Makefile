.PHONY: help test lint fmt run build build-dev install storybook

# Blaze runs test, run and build-dev locally when it is installed and works. CI, release builds,
# and targets Blaze has no equivalent for (lint, fmt) stay on Cargo.
BLAZE := $(if $(CI),,$(shell command -v blaze >/dev/null 2>&1 && blaze --version >/dev/null 2>&1 && echo blaze))

help: ## Show available commands
	@awk 'BEGIN { FS = ":.*## " } /^[a-zA-Z_-]+:.*## / { printf "  make %-10s %s\n", $$1, $$2 }' $(MAKEFILE_LIST)

# CI has no macOS job, so the Seatbelt tests run here. Set MISO_REQUIRE_SANDBOX=0 to skip them.
ifeq ($(shell uname -s),Darwin)
test: export MISO_REQUIRE_SANDBOX ?= 1
endif
test: ## Run tests
	$(if $(BLAZE),$(BLAZE) test,cargo test --locked --workspace)

# The plain check catches production code that uses a test helper: test targets enable `test-support`.
lint: ## Check formatting, file sizes, a plain build and strict Clippy
	cargo fmt --all --check
	./scripts/check-file-size.sh
	cargo check --workspace --locked
	cargo clippy --workspace --all-targets --locked -- -D warnings

fmt: ## Fix formatting
	cargo fmt --all

# `make run auth openrouter` forwards the words after `run` to miso.
# Use ARGS for flags make would parse itself: make run ARGS="--continue"
ifeq (run,$(firstword $(MAKECMDGOALS)))
  RUN_ARGS := $(wordlist 2,$(words $(MAKECMDGOALS)),$(MAKECMDGOALS))
  $(eval $(RUN_ARGS):;@:)
endif

run: ## Start Miso (extra words or ARGS="..." are passed to miso)
	$(if $(BLAZE),$(BLAZE) run -- $(RUN_ARGS) $(ARGS),cargo run --locked -- $(RUN_ARGS) $(ARGS))

build: ## Build Miso for production
	cargo build --release --locked

install: ## Install a release build of miso into ~/.cargo/bin
	cargo install --path . --locked --profile release

build-dev: ## Build Miso for local development
	$(if $(BLAZE),$(BLAZE) build,cargo build --locked)

storybook: ## Run the Storybook mock
	cd design/storybook && bun install && bun run storybook
