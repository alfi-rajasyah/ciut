#!/usr/bin/env bash
# Build the OpenTUI native library without FFmpeg into vendor/opentui-native.
# Release builds must use this library. It takes a few minutes.
#
# Needs Git and the Zig version that OpenTUI pins, as `zig` or in $ZIG. On macOS
# it also needs the Xcode command line tools.
#
# Usage: bash scripts/build-opentui.sh [platform]
set -euo pipefail

# Keep in sync with scripts/fetch-opentui.sh. The commit is the one that the
# release tag names, so a moved tag fails the build.
version=0.9.19
commit=56d37916b2f37f72271c2b557e18b9221ef5dabd

platform=${1:-}
if [ -z "$platform" ]; then
  case "$(uname -s)" in
    Linux) os=linux ;;
    Darwin) os=darwin ;;
    MINGW* | MSYS* | CYGWIN*) os=windows ;;
    *) echo "unsupported system: $(uname -s)" >&2; exit 1 ;;
  esac
  case "$(uname -m)" in
    x86_64 | amd64) arch=x64 ;;
    arm64 | aarch64) arch=arm64 ;;
    *) echo "unsupported architecture: $(uname -m)" >&2; exit 1 ;;
  esac
  platform=$os-$arch
fi

# OpenTUI's Zig target and output directory for each platform.
case "$platform" in
  linux-x64) zig_target=x86_64-linux-gnu.2.17 output=x86_64-linux ;;
  linux-arm64) zig_target=aarch64-linux-gnu.2.17 output=aarch64-linux ;;
  darwin-x64) zig_target=x86_64-macos.13.0 output=x86_64-macos ;;
  darwin-arm64) zig_target=aarch64-macos.13.0 output=aarch64-macos ;;
  windows-x64) zig_target=x86_64-windows-gnu output=x86_64-windows ;;
  windows-arm64) zig_target=aarch64-windows-gnu output=aarch64-windows ;;
  *) echo "unknown platform: $platform" >&2; exit 1 ;;
esac

root=$(cd "$(dirname "$0")/.." && pwd)
source=$root/vendor/opentui-source
target=$root/vendor/opentui-native
stamp="$version $platform without video"
if [ "$(cat "$target/.stamp" 2>/dev/null || true)" = "$stamp" ]; then
  echo "OpenTUI $stamp is already installed"
  exit 0
fi

if [ "$(git -C "$source" rev-parse HEAD 2>/dev/null || true)" != "$commit" ]; then
  rm -rf "$source"
  git -c advice.detachedHead=false clone --quiet --depth 1 --branch "v$version" \
    https://github.com/anomalyco/opentui.git "$source"
  if [ "$(git -C "$source" rev-parse HEAD)" != "$commit" ]; then
    echo "tag v$version does not name commit $commit" >&2
    exit 1
  fi
fi

zig=${ZIG:-zig}
wanted=$(cat "$source/.zig-version")
if ! actual=$("$zig" version 2>/dev/null) || [ "$actual" != "$wanted" ]; then
  echo "OpenTUI $version needs Zig $wanted, found ${actual:-none}" >&2
  exit 1
fi

cd "$source/packages/native"
sh scripts/prepare-zig-deps.sh
"$zig" build -Dvideo=false -Doptimize=ReleaseFast -Dlibrary-target="$zig_target"

rm -rf "$target"
mkdir -p "$target"
cp -R "lib/$output/." "$target/"

# All licenses of the library in one file, for scripts/licenses.sh.
miniaudio=src/vendor/miniaudio/miniaudio.h
for file in "$source/LICENSE" THIRD_PARTY_LICENSES/* zig-deps/*/LICENSE* \
  src/vendor/{lcms2,stb,wuffs}/LICENSE src/vendor/libwebp/{COPYING,PATENTS} "$miniaudio"; do
  printf '\n%s\nOpenTUI: %s\n\n' "$(printf -- '-%.0s' {1..80})" "${file#"$source/"}"
  if [ "$file" = "$miniaudio" ]; then
    sed -n '/^ALTERNATIVE 2 - MIT/,/^\*\//p' "$file" | sed '$d'
  else
    cat "$file"
  fi
done > "$target/LICENSES"
echo "$stamp" > "$target/.stamp"
echo "Installed OpenTUI $stamp"
