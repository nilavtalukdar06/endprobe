#!/bin/sh
# Installs the Endprobe program for macOS or Linux:
#
#   curl -fsSL https://raw.githubusercontent.com/nilavtalukdar06/endprobe/main/install.sh | sh
#
# ENDPROBE_VERSION       Version to install, such as 0.2.0. Default: the latest
# ENDPROBE_INSTALL_DIR   Folder to install to. Default: ~/.local/bin
set -eu

repository="https://github.com/nilavtalukdar06/endprobe"

fail() {
  echo "endprobe: $1" >&2
  exit 1
}

main() {
  command -v curl >/dev/null || fail "curl is needed"
  command -v tar >/dev/null || fail "tar is needed"

  system=$(uname -s)
  processor=$(uname -m)
  if [ "$system" = Darwin ] && [ "$(sysctl -n hw.optional.arm64 2>/dev/null)" = 1 ]; then
    processor=arm64
  fi
  case "$processor" in
    arm64 | aarch64) processor=aarch64 ;;
    x86_64 | amd64) processor=x86_64 ;;
    *) fail "there is no program for the processor $processor. Use the Docker image" ;;
  esac
  case "$system" in
    Darwin) target="$processor-apple-darwin" ;;
    Linux)
      if ldd --version 2>&1 | grep -qi musl; then
        fail "there is no program for Linux with musl. Use the Docker image"
      fi
      target="$processor-unknown-linux-gnu"
      ;;
    *) fail "there is no program for $system here. See $repository/releases" ;;
  esac

  if [ -n "${ENDPROBE_VERSION:-}" ]; then
    source="$repository/releases/download/v${ENDPROBE_VERSION#v}"
  else
    source="$repository/releases/latest/download"
  fi
  source=${ENDPROBE_DOWNLOAD_URL:-$source}
  archive="endprobe-$target.tar.gz"
  folder=${ENDPROBE_INSTALL_DIR:-$HOME/.local/bin}

  work=$(mktemp -d)
  trap 'rm -rf "$work"' EXIT
  echo "Downloading $archive"
  curl -fsSL "$source/$archive" -o "$work/$archive" ||
    fail "could not download $source/$archive"
  curl -fsSL "$source/checksums.txt" -o "$work/checksums.txt" ||
    fail "could not download the checksums"

  expected=$(awk -v name="$archive" '$2 == name { print $1 }' "$work/checksums.txt")
  if command -v sha256sum >/dev/null; then
    actual=$(sha256sum "$work/$archive" | cut -d ' ' -f 1)
  else
    actual=$(shasum -a 256 "$work/$archive" | cut -d ' ' -f 1)
  fi
  if [ -z "$expected" ] || [ "$expected" != "$actual" ]; then
    fail "the download does not match its checksum, so nothing was installed"
  fi

  tar -xzf "$work/$archive" -C "$work" endprobe
  "$work/endprobe" --version >/dev/null || fail "the program does not run on this system"
  mkdir -p "$folder"
  mv -f "$work/endprobe" "$folder/endprobe"

  echo "Installed $("$folder/endprobe" --version) in $folder"
  program=endprobe
  case ":$PATH:" in
    *":$folder:"*) ;;
    *) program="\"$folder/endprobe\"" ;;
  esac
  echo
  echo "Connect your client. For example, for Claude Code:"
  echo
  echo "  $("$folder/endprobe" config claude)"
  echo
  echo "For another client, run: $program config <client>"
  echo "Clients: claude, claude-desktop, codex, cursor, gemini, opencode, vscode, json"
}

main
