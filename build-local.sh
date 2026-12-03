#!/usr/bin/env bash
set -euo pipefail

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
cd "$repo_root"

# Keep local-distribution privacy invariants intact before spending time on a
# release build. This is also the mandatory first check after an upstream merge.
bash "$repo_root/scripts/check-local-only-policy.sh"

if ! command -v dotslash >/dev/null 2>&1; then
  echo "DotSlash is required. Install it with: cargo install dotslash" >&2
  exit 1
fi

cargo build -p xai-grok-pager-bin --release
echo "Built: $repo_root/target/release/xai-grok-pager"
