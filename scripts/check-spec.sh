#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/../plan"
sha256sum --check --quiet SHA256SUMS
python3 m0/check-spec.py
python3 ../scripts/check-adapters.py
