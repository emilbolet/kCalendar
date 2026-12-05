MOCKDIR := target/mock-home
PORT ?= 8765

.PHONY: help test run run-mock lint fmt release mock dev-deps clean

help:
	@echo "make test | run | run-mock | mock | lint | fmt | release | dev-deps | clean"

test:
	cargo test --workspace

# Against the REAL account: the token from the keyring (or KCALENDAR_TOKEN).
run:
	cargo run -p kcalendar

# The app against the fake Infomaniak server, with throw-away data. Safe for UI work.
run-mock:
	@mkdir -p $(MOCKDIR)
	@python3 tools/mock_server.py $(PORT) & echo $$! > target/mock.pid; sleep 1; \
	KCALENDAR_DATA_DIR=$(CURDIR)/$(MOCKDIR)/data KCALENDAR_API_BASE=http://127.0.0.1:$(PORT) \
	KCALENDAR_TOKEN=test-token cargo run -p kcalendar; \
	kill `cat target/mock.pid` 2>/dev/null; rm -f target/mock.pid

# Just the fake server, with a demo week of events (for integration tests or a second terminal).
mock:
	python3 tools/mock_server.py $(PORT)

lint:
	cargo fmt --all --check
	cargo clippy --workspace --all-targets -- -D warnings

fmt:
	cargo fmt --all

release:
	cargo build --release -p kcalendar

# Linux build dependencies for Slint (winit + femtovg) and the mock server.
dev-deps:
	sudo apt install build-essential pkg-config libfontconfig1-dev libxkbcommon-dev \
		libxcb-shape0-dev libxcb-xfixes0-dev python3-dateutil

clean:
	cargo clean
