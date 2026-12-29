#!/usr/bin/env bash
# Download the prebuilt OpenTUI native library into vendor/opentui-native.
# Development only: this build contains FFmpeg (LGPL). Release builds must use
# a library built with -Dvideo=false.
#
# Usage: bash scripts/fetch-opentui.sh [platform]
set -euo pipefail

# Keep in sync with the opentui version in Cargo.toml.
version=0.9.19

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

case "$platform" in
  linux-x64) expected=0605fc5730ecfbd6a115ae339e1a149c03f6f65df0e3b47304d502f3110d90f3 ;;
  linux-arm64) expected=947a01c6e9766e9754fffa0b200dac11f1f0646919c6c03aa0dd65d329c238d4 ;;
  darwin-x64) expected=5fccf3c7533cab4bf767ec4e581bac7a16d69668a495115737998c6212fc92eb ;;
  darwin-arm64) expected=101f670350c17bce1d6c286feb1ea6cc3ca537527bb0673b08755f272bebdf7b ;;
  windows-x64) expected=07b6d9e8dc90f798d020109f4588eb78dad4883f88020e159c0560580fa835b0 ;;
  windows-arm64) expected=fc9c523f540d125b34532c6b1bc41c098f114856f05d9cea32b0061ec2c3ae0c ;;
  *) echo "unknown platform: $platform" >&2; exit 1 ;;
esac

root=$(cd "$(dirname "$0")/.." && pwd)
target=$root/vendor/opentui-native
stamp="$version $platform"
if [ "$(cat "$target/.stamp" 2>/dev/null || true)" = "$stamp" ]; then
  echo "OpenTUI $stamp is already installed"
  exit 0
fi

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
curl -fL --retry 5 --retry-all-errors --silent --show-error -o "$tmp/opentui.zip" \
  "https://github.com/anomalyco/opentui/releases/download/v$version/opentui-native-v$version-$platform.zip"

if command -v sha256sum >/dev/null; then
  actual=$(sha256sum < "$tmp/opentui.zip" | cut -d' ' -f1)
else
  actual=$(shasum -a 256 < "$tmp/opentui.zip" | cut -d' ' -f1)
fi
if [ "$actual" != "$expected" ]; then
  echo "checksum mismatch for $platform: expected $expected, got $actual" >&2
  exit 1
fi

rm -rf "$target"
mkdir -p "$target"
if command -v unzip >/dev/null; then
  unzip -q "$tmp/opentui.zip" -d "$target"
else
  # Git Bash has no unzip, but the tar.exe in Windows reads zip files.
  "$(cygpath -S)/tar.exe" -xf "$(cygpath -w "$tmp/opentui.zip")" -C "$(cygpath -w "$target")"
fi
echo "$stamp" > "$target/.stamp"
echo "Installed OpenTUI $stamp"
