#!/usr/bin/env bash
# Builds the program for one platform of a release and packages it, which is
# what the release workflow does before it publishes. Everything lands in
# `out/`:
#
#   autoclaw-<platform>.tar.gz, or autoclaw-win32-x64.zip
#       the executable with the licence files; install.sh downloads the
#       former and takes `autoclaw` from its top
#   the same name with .sha256 appended
#       the checksum of the archive. It names the archive by its file name
#       alone, which is how install.sh looks it up.
#   autoclaw-<platform>-<version>.tgz
#       the npm package of the platform (npm/pack.sh)
#
#   bash .github/scripts/build-release.sh <target> <platform> <version>
#
# <version> may carry the "v" of the tag. The build runs from the root of
# the repository.
#
# A build for a machine other than the runner's is a cross build:
#   darwin-arm64  Apple's toolchain builds for arm64 on an Intel Mac.
#   linux-arm64   On an x64 machine the C code, which only `ring` has, is
#                 compiled and linked by Zig: it brings musl, so the
#                 executable is static like the one for x64. Zig's path is
#                 in ZIG. The program is then started through qemu-user.
# Before it is packaged, the program of each platform is started once with
# `--version`, where the machine can run it; for darwin-arm64 the
# architecture of the file is checked instead.

set -eu

if [ "$#" -ne 3 ]; then
  echo "usage: $0 <target> <platform> <version>" >&2
  exit 1
fi
target=$1
platform=$2
version=${3#v}

cd "$(dirname "$0")/../.."
bin="target/$target/release"

case "$platform" in
  linux-x64 | linux-arm64 | win32-x64 | darwin-x64 | darwin-arm64) ;;
  *)
    echo "unknown platform '$platform'" >&2
    exit 1
    ;;
esac

# The cross build of linux-arm64 on an x64 machine: Zig compiles and links
# the C code, which only `ring` has. Everything it needs is given to the
# build with `env`; the other builds are plain.
cross=false
if [ "$platform" = linux-arm64 ] && [ "$(uname -m)" != aarch64 ]; then
  : "${ZIG:?Zig is needed for the cross build of linux-arm64: set ZIG to its path}"
  # Zig is told the target here, in its own spelling, and brings the C
  # library with its start files. The build appends the target in Rust's
  # spelling, which Zig cannot read, and adds start files of its own, which
  # would be there twice, and a workaround for a processor erratum that
  # Zig's linker does not know: the wrapper that is the compiler drops the
  # first and the third, a flag to the compiler the second.
  triple=aarch64-linux-musl
  wrap=$(mktemp -d)
  trap 'rm -rf "$wrap"' EXIT
  cat >"$wrap/zig-cc" <<'EOF'
#!/usr/bin/env bash
args=()
for arg in "$@"; do
  case "$arg" in
    --target=* | -Wl,--fix-cortex-a53-843419) continue ;;
  esac
  args+=("$arg")
done
exec "$ZIG" cc -target "$TRIPLE" "${args[@]}"
EOF
  chmod 755 "$wrap/zig-cc"
  cross=true
fi

if [ "$cross" = true ]; then
  env \
    "CC_aarch64-unknown-linux-musl=$wrap/zig-cc" \
    "AR_aarch64-unknown-linux-musl=$ZIG ar" \
    "RANLIB_aarch64-unknown-linux-musl=$ZIG ranlib" \
    "CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_LINKER=$wrap/zig-cc" \
    "ZIG=$ZIG" \
    "TRIPLE=$triple" \
    "RUSTFLAGS=-C link-self-contained=no" \
    cargo build --release --locked --target "$target"
else
  cargo build --release --locked --target "$target"
fi

# The program starts.
case "$platform" in
  win32-x64) exe="$bin/autoclaw.exe" ;;
  *) exe="$bin/autoclaw" ;;
esac
case "$platform" in
  *-x64) machine=x86_64 ;;
  *-arm64) machine=aarch64 ;;
esac
if [ "$(uname -m)" = "$machine" ]; then
  "$exe" --version
elif [ "$platform" = linux-arm64 ]; then
  qemu-aarch64 "$exe" --version
else
  lipo -archs "$exe" | grep -qx arm64
fi

# The archive and its checksum.
rm -rf out dist
mkdir -p out dist
cp LICENSE THIRD_PARTY_LICENSES.md assets/fonts/LICENSE-Geist.txt dist/
if [ "$platform" = win32-x64 ]; then
  cp "$bin/autoclaw.exe" dist/autoclaw.exe
  powershell -NoProfile -Command "Compress-Archive -Path dist/* -DestinationPath out/autoclaw-$platform.zip"
  archive="autoclaw-$platform.zip"
else
  cp "$bin/autoclaw" dist/autoclaw
  chmod 755 dist/autoclaw
  (cd dist && tar -czf "../out/autoclaw-$platform.tar.gz" autoclaw LICENSE THIRD_PARTY_LICENSES.md LICENSE-Geist.txt)
  archive="autoclaw-$platform.tar.gz"
fi
(
  cd out
  if command -v sha256sum >/dev/null; then
    sha256sum "$archive"
  else
    # macOS has shasum and not always sha256sum; the line is the same.
    shasum -a 256 "$archive"
  fi >"$archive.sha256"
)

# The npm package of the platform. The script is run through bash: in a
# checkout it has no permission to run of its own.
bash npm/pack.sh "$version" "$platform=dist/$(basename "$exe")"
mv npm/dist/*.tgz out/
ls -l out/
