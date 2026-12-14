.PHONY: build release test lint fmt smoke run clean

build:
	cargo build

release:
	cargo build --release

test:
	cargo test

lint:
	cargo clippy --all-targets -- -D warnings

fmt:
	cargo fmt

smoke: build
	BIN=./target/debug/casaos-rs ./scripts/smoke-test.sh

run:
	cargo run -- --config ./config/casaos.conf

clean:
	cargo clean
