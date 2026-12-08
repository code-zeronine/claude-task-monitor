#!/usr/bin/env bash

set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")"

# 최초 설치 시 Cargo.lock 생성
[[ -f Cargo.lock ]] || cargo generate-lockfile

cargo fmt
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
cargo build --release --locked

mkdir -p "$HOME/.local/bin"

install -m 755 \
  target/release/claude-task-monitor \
  "$HOME/.local/bin/claude-task-monitor"

printf 'Installed: %s\n' \
  "$HOME/.local/bin/claude-task-monitor"
