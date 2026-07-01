#!/usr/bin/env bash
#
# Build script for Claude Code Monitor
# Usage: ./scripts/build.sh          # build with current version from package.json
#        ./scripts/build.sh 0.2.0    # bump version and build
#
# Output artifacts are in:
#   src-tauri/target/release/bundle/{macos,msi,nsis,dmg,app/}
#
set -euo pipefail

cd "$(dirname "$0")/.."

# --- Use system Node ---
export NVM_DIR="$HOME/.nvm"
[ -s "$NVM_DIR/nvm.sh" ] && source "$NVM_DIR/nvm.sh"
nvm use system 2>/dev/null || true

NODE_VER=$(node -v | sed 's/v//' | cut -d. -f1)
if [ "$NODE_VER" -lt 18 ]; then
  echo "ERROR: Node 18+ required, got $(node -v)"
  echo "Run: nvm use system  (or upgrade Node)"
  exit 1
fi

echo "Node: $(node -v), npm: $(npm -v), Rust: $(rustc --version)"

# --- Version bump if argument provided ---
if [ -n "${1:-}" ]; then
  echo "Bumping version to $1"
  npm version "$1" --no-git-tag-version
  # Also update tauri.conf.json version
  python3 -c "
import json, sys
with open('src-tauri/tauri.conf.json') as f:
    cfg = json.load(f)
cfg['version'] = '$1'
with open('src-tauri/tauri.conf.json', 'w') as f:
    json.dump(cfg, f, indent=2)
    f.write('\n')
"
fi

VERSION=$(node -p "require('./package.json').version")
echo "Building version $VERSION ..."

# --- Install deps ---
echo "Installing frontend dependencies..."
npm install --frozen-lockfile 2>/dev/null || npm install

# --- Build ---
echo "Running tauri build..."
npx tauri build

echo ""
echo "Build complete. Artifacts:"
echo "  src-tauri/target/release/bundle/"
find src-tauri/target/release/bundle/ -maxdepth 2 -type f 2>/dev/null | sed 's/^/  /'
