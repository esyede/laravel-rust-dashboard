#!/usr/bin/env bash
set -euo pipefail

# Usage: ./release.sh [target-triple]
#   ./release.sh                            # this machine's platform
#   ./release.sh x86_64-unknown-linux-gnu   # needs that target's toolchain and linker
# For a Linux build from any machine, build the container image instead
# (see docs/deployment.md).

cd "$(dirname "$0")"

command -v cargo >/dev/null || { echo "cargo not found"; exit 1; }

TARGET="${1:-}"
NAME=laravel-rust-dashboard

# Shown on the admin dashboard; override with VERSION=…
VERSION="${VERSION:-$(git describe --tags --always --dirty 2>/dev/null || echo dev)}"
export APP_VERSION="$VERSION"

echo "Building $NAME $VERSION${TARGET:+ ($TARGET)}..."
if [ -n "$TARGET" ]; then
	cargo build --release --locked --target "$TARGET"
	BINARY="target/$TARGET/release/$NAME"
else
	cargo build --release --locked
	BINARY="target/release/$NAME"
fi

# The binary reads public/, lang/ and resources/views from its working
# directory (or APP_BASE_PATH) at run time, so they ship beside it.
DIST="dist/$NAME-$VERSION${TARGET:+-$TARGET}"
rm -rf "$DIST"
mkdir -p "$DIST/resources" "$DIST/storage/app" "$DIST/storage/logs"
cp "$BINARY" "$DIST/$NAME"
cp -R public lang "$DIST/"
cp -R resources/views "$DIST/resources/views"
cp .env.example "$DIST/.env.example"
tar -czf "$DIST.tar.gz" -C dist "$(basename "$DIST")"

echo
echo "Done: $DIST.tar.gz ($(du -h "$DIST.tar.gz" | cut -f1)), $NAME $VERSION"
echo "Ship: unpack on the server, add .env (or set the environment), keep storage/ writable and persistent,"
echo "then run ./$NAME migrate --force and restart the server, the queue worker and the scheduler."
