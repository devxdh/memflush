.PHONY: help check fmt lint doc test build smoke

help: ## Show available developer commands
	@grep -E '^[a-zA-Z_-]+:.*?## ' $(MAKEFILE_LIST) | awk 'BEGIN {FS = ":.*?## "}; {printf "  %-12s %s\n", $$1, $$2}'

fmt: ## Check Rust formatting (CI default Tall layout)
	cargo fmt --all -- --config fn_params_layout=Tall --check

lint: ## Run clippy with warnings as errors
	cargo clippy --all-targets --locked -- -D warnings

doc: ## Verify rustdoc builds without warnings
	RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --locked

test: ## Run offline unit and loopback contract tests
	cargo test --locked

check: fmt lint doc test ## Run all local CI checks
	bash -n install.sh

build: ## Build stripped release binary at target/release/memflush
	cargo build --release --locked

smoke: build ## Run offline proxy self-checks
	./target/release/memflush smoke --offline
