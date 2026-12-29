#!/usr/bin/env bash
# Run the standard feature matrix plus explicit opt-in native host coverage.
set -euo pipefail
cd "$(dirname "$0")/.."
python3 -B scripts/check_version.py
cargo fmt --check
for features in '' runtime local directives otlp local,otlp local,otlp,directives native native,local,otlp,directives; do
    echo "CHECK $features"
    cargo clippy --locked --no-default-features --features "$features" --all-targets -- -D warnings
    cargo test --locked --no-default-features --features "$features"
done
RUSTDOCFLAGS='-D warnings' cargo doc --locked --all-features --no-deps
