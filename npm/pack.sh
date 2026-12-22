#!/usr/bin/env bash
# Makes the npm packages of one release: for every platform given, the
# package `autoclaw-<platform>` holding the executable, and its tarball.
# The `autoclaw` package (in npm/autoclaw) depends on them.
#
#   npm/pack.sh <version> <platform>=<executable>...
#
# where <platform> is linux-x64, linux-arm64, darwin-x64, darwin-arm64 or
# win32-x64, and <executable> is the program built for it. The packages and
# the tarballs land in npm/dist/. Publishing is a separate step:
#   for tgz in npm/dist/*.tgz; do npm publish "$tgz"; done
#   npm publish npm/autoclaw

set -eu

if [ "$#" -lt 2 ]; then
  echo "usage: $0 <version> <platform>=<executable>..." >&2
  exit 1
fi
version=$1
shift

here=$(cd "$(dirname "$0")" && pwd)
dist="$here/dist"
rm -rf "$dist"
mkdir -p "$dist"

for pair in "$@"; do
  platform=${pair%%=*}
  executable=${pair#*=}
  case "$platform" in
    linux-x64 | linux-arm64) os=linux ;;
    darwin-x64 | darwin-arm64) os=darwin ;;
    win32-x64) os=win32 ;;
    *)
      echo "unknown platform '$platform'" >&2
      exit 1
      ;;
  esac
  arch=${platform##*-}
  if [ ! -f "$executable" ]; then
    echo "no executable at $executable" >&2
    exit 1
  fi

  name="autoclaw-$platform"
  package="$dist/$name"
  mkdir -p "$package"
  # The licence of the program and, for the built-in Geist font, the notice
  # and the licence text; both must travel with the executable.
  cp "$here/../LICENSE" "$package/LICENSE"
  cp "$here/../THIRD_PARTY_LICENSES.md" "$package/THIRD_PARTY_LICENSES.md"
  cp "$here/../assets/fonts/LICENSE-Geist.txt" "$package/LICENSE-Geist.txt"
  sed -e "s/__PLATFORM__/$platform/g" \
      -e "s/__OS__/$os/g" \
      -e "s/__ARCH__/$arch/g" \
      -e "s/__VERSION__/$version/g" \
      "$here/platform/package.json" >"$package/package.json"
  if [ "$os" = win32 ]; then
    cp "$executable" "$package/autoclaw.exe"
  else
    cp "$executable" "$package/autoclaw"
    chmod 755 "$package/autoclaw"
  fi
  # The binary is an optional dependency; `npm pack` keeps the package small
  # and its listing complete.
  (cd "$package" && npm pack --pack-destination "$dist" >/dev/null)
  echo "$name-$version.tgz"
done
