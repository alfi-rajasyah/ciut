#!/usr/bin/env bash
# Make the files of a release in target/release-files: an archive for each
# platform, the install scripts, and SHA256SUMS.
#
# Usage: bash scripts/package.sh <folder with ciut-<platform>/ciut for each platform>
set -euo pipefail

builds=$(cd "$1" && pwd)
cd "$(dirname "$0")/.."

bash scripts/licenses.sh
rust_licenses=$(rustc --print sysroot)/share/doc/rust/COPYRIGHT-library.html

output=$PWD/target/release-files
rm -rf "$output"
mkdir -p "$output"
cp scripts/install.sh scripts/install.ps1 "$output/"

for platform in linux-x64 linux-arm64 macos-x64 macos-arm64 windows-x64; do
  name=ciut-$platform
  folder=target/package/$name
  rm -rf "$folder"
  mkdir -p "$folder"
  cp LICENSE target/THIRD_PARTY_LICENSES CHANGELOG.md "$folder/"
  cp "$rust_licenses" "$folder/RUST_LICENSES.html"
  if [ "$platform" = windows-x64 ]; then
    cp "$builds/$name/ciut.exe" "$folder/"
    (cd target/package && zip -qr "$output/$name.zip" "$name")
  else
    # Workflow artifacts lose the permission to execute.
    install -m 755 "$builds/$name/ciut" "$folder/ciut"
    tar -czf "$output/$name.tar.gz" --owner=0 --group=0 -C target/package "$name"
  fi
done

(cd "$output" && sha256sum -- * > SHA256SUMS && cat SHA256SUMS)
