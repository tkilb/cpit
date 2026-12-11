#!/usr/bin/env bash
set -euo pipefail

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$repo_root"

if [[ ! -f "Cargo.toml" ]]; then
  echo "[verify] Cargo.toml not found yet (Phase 1 not initialized). Skipping cargo checks."
  exit 0
fi

echo "[verify] Checking formatting..."
cargo fmt --all -- --check

echo "[verify] Running clippy..."
cargo clippy --all-targets -- -D warnings

echo "[verify] Running unit & integration tests..."
cargo test --all-targets

echo "[verify] All checks passed."
