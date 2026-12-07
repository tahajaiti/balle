#!/usr/bin/env bash
# balle installer (Linux & macOS).
#
#   ./install.sh
#
# Builds from source with Cargo (or downloads a release archive), then installs:
#   balle      -> ~/.local/bin/balle (or $BALLE_BIN)
#   the skill  -> ~/.agents/skills/balle, ~/.gemini/skills/balle, ~/.claude/skills/balle,
#                 ~/.codex/skills/balle, and ~/.config/opencode/skills/balle (where present)
#
# Options (after `bash -s --` when piping):
#   --no-setup      install binary + skill only (agents: then `balle setup --yes ...`)
#   --source        build from source even if a release archive is available
#   --uninstall     stop background patrol and remove installed binary + skill files
set -euo pipefail

BIN_DIR=${BALLE_BIN:-$HOME/.local/bin}
GH=${BALLE_GH:-kyojin/balle}
ARGS=" $* "

say()  { printf '  \033[38;5;172m▣\033[0m %s\n' "$*"; }
fail() { printf '  \033[31m✗\033[0m %s\n' "$*" >&2; exit 1; }

OS=$(uname -s)
ARCH=$(uname -m)
case "$OS" in
  Linux|Darwin) ;;
  *) fail "unsupported OS: $OS (balle supports Linux and macOS)" ;;
esac

if [[ "$ARGS" == *" --uninstall "* ]]; then
  if [[ "$OS" == Darwin ]]; then
    launchctl bootout "gui/$(id -u)/ai.balle.watch" 2>/dev/null || true
    rm -f "$HOME/Library/LaunchAgents/ai.balle.watch.plist"
  else
    if command -v systemctl >/dev/null 2>&1; then
      systemctl --user disable --now balle-watch.timer 2>/dev/null || true
      systemctl --user stop balle-watch.service 2>/dev/null || true
    fi
    UNIT_DIR="${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user"
    rm -f "$UNIT_DIR/balle-watch.service" "$UNIT_DIR/balle-watch.timer"
    if command -v systemctl >/dev/null 2>&1; then
      systemctl --user daemon-reload 2>/dev/null || true
    fi
    if command -v crontab >/dev/null 2>&1 && crontab -l 2>/dev/null | grep -q '# balle-watch'; then
      crontab -l 2>/dev/null | grep -v '# balle-watch' | crontab - 2>/dev/null || true
    fi
  fi
  rm -rf "$BIN_DIR/balle" \
         "$HOME/.agents/skills/balle" \
         "$HOME/.gemini/skills/balle" \
         "$HOME/.claude/skills/balle" \
         "$HOME/.codex/skills/balle" \
         "${XDG_CONFIG_HOME:-$HOME/.config}/opencode/skills/balle"
  say "balle removed. your notes and history are still in ~/.balle"
  exit 0
fi

WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT
PKG=""

SRC=""
if [[ -f "${BASH_SOURCE[0]:-}" ]]; then
  SRC=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
fi

build_from() {
  if [[ -x "$HOME/.cargo/bin/cargo" ]] && ! command -v cargo >/dev/null 2>&1; then
    export PATH="$HOME/.cargo/bin:$PATH"
  fi
  command -v cargo >/dev/null 2>&1 || fail "building from source needs Rust/Cargo (https://rustup.rs)"
  say "building balle from source (release)…"
  (cd "$1" && cargo build --release --quiet)
  mkdir -p "$WORK/pkg"
  cp "$1/target/release/balle" "$WORK/pkg/balle"
  cp "$1/skills/balle/SKILL.md" "$WORK/pkg/SKILL.md"
  PKG="$WORK/pkg"
}

case "$OS-$ARCH" in
  Linux-x86_64|Linux-amd64)   ASSET="balle-linux-x86_64.tar.gz" ;;
  Linux-aarch64|Linux-arm64)  ASSET="balle-linux-aarch64.tar.gz" ;;
  Darwin-*)                   ASSET="balle-macos.tar.gz" ;;
  *)                          ASSET="balle-$(echo "$OS-$ARCH" | tr '[:upper:]' '[:lower:]').tar.gz" ;;
esac

if [[ -n "$SRC" && -f "$SRC/Cargo.toml" ]]; then
  build_from "$SRC"
elif [[ "$ARGS" != *" --source "* ]] && \
     curl -fsSL "${BALLE_URL:-https://github.com/$GH/releases/latest/download/$ASSET}" -o "$WORK/balle.tgz" 2>/dev/null; then
  say "downloaded latest release ($ASSET)"
  tar -xzf "$WORK/balle.tgz" -C "$WORK"
  PKG="$WORK/balle"
else
  say "fetching source…"
  git clone --depth 1 -q "https://github.com/$GH.git" "$WORK/src"
  build_from "$WORK/src"
fi

# Install binary (replace rather than overwrite in-place so running binaries/signatures never fault).
mkdir -p "$BIN_DIR"
rm -f "$BIN_DIR/balle"
cp "$PKG/balle" "$BIN_DIR/balle"
chmod +x "$BIN_DIR/balle"
say "balle → $BIN_DIR/balle"

case ":$PATH:" in
  *":$BIN_DIR:"*) ;;
  *)
    SHELL_NAME=$(basename "${SHELL:-/bin/bash}")
    if [[ "$SHELL_NAME" == "fish" ]]; then
      RC="${XDG_CONFIG_HOME:-$HOME/.config}/fish/config.fish"
      mkdir -p "$(dirname "$RC")"
      LINE="fish_add_path \"$BIN_DIR\""
    elif [[ "$SHELL_NAME" == "zsh" ]]; then
      RC="$HOME/.zshrc"
      LINE="export PATH=\"$BIN_DIR:\$PATH\""
    else
      if [[ "$OS" == Darwin ]]; then
        RC="$HOME/.bash_profile"
      else
        RC="$HOME/.bashrc"
      fi
      LINE="export PATH=\"$BIN_DIR:\$PATH\""
    fi
    if [[ ! -f "$RC" ]] || ! grep -qsF "$BIN_DIR" "$RC"; then
      printf '\n# balle\n%s\n' "$LINE" >> "$RC"
    fi
    export PATH="$BIN_DIR:$PATH"
    say "added $BIN_DIR to PATH in ${RC/#$HOME/~}"
    ;;
esac

# Install skill across discovered agent ecosystems.
install_skill() {
  local dest="$1"
  mkdir -p "$dest"
  cp "$PKG/SKILL.md" "$dest/SKILL.md"
  say "skill → ${dest/#$HOME/~}"
}

if [[ -d "$HOME/.agents" || -d "$HOME/.gemini/antigravity" ]]; then
  install_skill "$HOME/.agents/skills/balle"
fi
for agent in claude codex gemini; do
  if [[ -d "$HOME/.$agent" ]]; then
    install_skill "$HOME/.$agent/skills/balle"
  fi
done
OPENCODE_CFG="${XDG_CONFIG_HOME:-$HOME/.config}/opencode"
if [[ -d "$OPENCODE_CFG" || -d "$HOME/.local/share/opencode" ]]; then
  install_skill "$OPENCODE_CFG/skills/balle"
fi

if [[ "$ARGS" != *" --no-setup "* ]] && [[ -r /dev/tty ]] && [[ -t 1 ]]; then
  "$BIN_DIR/balle" setup < /dev/tty
  exit 0
fi

echo
say "next:  balle setup     (agents: balle setup --yes --analyst claude|codex|gemini|opencode|off)"
echo
