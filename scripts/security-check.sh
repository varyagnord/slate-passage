#!/usr/bin/env bash
# Run in a clean checkout, or after staging all intended release changes.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
git diff --quiet || { echo "Stage or resolve unstaged changes first" >&2; exit 1; }
umask 077
snapshot=$(mktemp -d)
trap 'rm -rf -- "$snapshot"' EXIT
git checkout-index --all --prefix="$snapshot/"
gitleaks dir --redact --no-banner "$snapshot"
python3 -B scripts/check-security-skills.py
python3 -B scripts/sber_statements_test.py
cargo audit
cargo deny --locked --workspace --all-features check advisories bans sources
cargo clippy --locked --workspace --all-targets -- -D clippy::correctness
cargo test --locked -p miropencart-app
