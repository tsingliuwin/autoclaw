#!/usr/bin/env bash
# Installs the AutoClaw executable from a release: downloads the archive for
# this machine, checks its SHA-256 and puts the executable into ~/.local/bin
# (or $PREFIX/bin). Nothing else is needed at run time.
#
#   curl -fsSL https://raw.githubusercontent.com/tsingliuwin/autoclaw/main/install.sh | sh
#
# Environment:
#   AUTOCLAW_VERSION   a release version without the "v" (default: the latest)
#   PREFIX             an installation prefix (default: ~/.local)
#   AUTOCLAW_RELEASES  the base URL of the releases
#                      (default: https://github.com/tsingliuwin/autoclaw/releases)

set -eu

version="${AUTOCLAW_VERSION:-latest}"
prefix="${PREFIX:-$HOME/.local}"
releases="${AUTOCLAW_RELEASES:-https://github.com/tsingliuwin/autoclaw/releases}"

case "$(uname -s)" in
  Linux) os=linux ;;
  Darwin) os=darwin ;;
  *)
    echo "AutoClaw has builds for Linux and macOS; on Windows use the npm package (npm install -g autoclaw) or the release archive." >&2
    exit 1
    ;;
esac
case "$(uname -m)" in
  x86_64 | amd64) arch=x64 ;;
  aarch64 | arm64) arch=arm64 ;;
  *)
    echo "No AutoClaw build for $(uname -m)." >&2
    exit 1
    ;;
esac
platform="$os-$arch"

if [ "$version" = latest ]; then
  base="$releases/latest/download"
else
  base="$releases/download/v$version"
fi
archive="autoclaw-$platform.tar.gz"

command -v curl >/dev/null || {
  echo "curl is needed to download AutoClaw." >&2
  exit 1
}

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

echo "Downloading $base/$archive ..."
curl -fsSL "$base/$archive" -o "$work/$archive"
curl -fsSL "$base/$archive.sha256" -o "$work/$archive.sha256"

# The checksum file names the archive; check the bytes that arrived.
expected=$(awk -v file="$archive" '$2 == file || $2 == "*" file {print $1}' "$work/$archive.sha256")
if [ -z "$expected" ]; then
  echo "The checksum file for $archive is not usable." >&2
  exit 1
fi
if command -v sha256sum >/dev/null; then
  actual=$(sha256sum "$work/$archive" | awk '{print $1}')
else
  actual=$(shasum -a 256 "$work/$archive" | awk '{print $1}')
fi
if [ "$actual" != "$expected" ]; then
  echo "The checksum of $archive does not match: downloaded $actual, expected $expected." >&2
  exit 1
fi

tar -xzf "$work/$archive" -C "$work" autoclaw
mkdir -p "$prefix/bin"
install -m 755 "$work/autoclaw" "$prefix/bin/autoclaw"

echo ""
echo "AutoClaw installed: $prefix/bin/autoclaw"
case ":$PATH:" in
  *":$prefix/bin:"*) ;;
  *)
    echo "Add it to your PATH:  export PATH=\"\$PATH:$prefix/bin\""
    ;;
esac
echo ""
echo "To configure, run:"
echo "  autoclaw setup"
echo ""
echo "To use, run:"
echo "  autoclaw"
