#!/usr/bin/env bash
# Builds a release archive for the current OS/architecture and optionally publishes on GitHub.
set -euo pipefail
cd "$(dirname "$0")/.."

VERSION=$(grep -m1 '^version' Cargo.toml | sed 's/.*"\(.*\)".*/\1/')
OS=$(uname -s)
ARCH=$(uname -m)

case "$OS-$ARCH" in
  Linux-x86_64|Linux-amd64)   ARCHIVE="balle-linux-x86_64.tar.gz" ;;
  Linux-aarch64|Linux-arm64)  ARCHIVE="balle-linux-aarch64.tar.gz" ;;
  Darwin-*)                   ARCHIVE="balle-macos.tar.gz" ;;
  *)                          ARCHIVE="balle-$(echo "$OS-$ARCH" | tr '[:upper:]' '[:lower:]').tar.gz" ;;
esac

OUT=.build/dist/balle
rm -rf .build/dist && mkdir -p "$OUT"

cargo build --release
cp target/release/balle "$OUT/balle"
cp skills/balle/SKILL.md "$OUT/SKILL.md"
if [[ "$OS" == Darwin ]]; then
  codesign --force --sign - "$OUT/balle" >/dev/null 2>&1 || true
fi

tar -C .build/dist -czf ".build/dist/$ARCHIVE" balle
if command -v sha256sum >/dev/null 2>&1; then
  (cd .build/dist && sha256sum "$ARCHIVE" | tee "$ARCHIVE.sha256")
else
  (cd .build/dist && shasum -a 256 "$ARCHIVE" | tee "$ARCHIVE.sha256")
fi

[[ "${DRY:-}" == 1 ]] && exit 0
gh release create "v$VERSION" ".build/dist/$ARCHIVE" ".build/dist/$ARCHIVE.sha256" \
  --title "balle $VERSION" \
  --notes "Install: clone and run ./install.sh"
