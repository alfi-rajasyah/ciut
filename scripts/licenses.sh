#!/usr/bin/env bash
# Write the licenses of everything in the release package to
# target/THIRD_PARTY_LICENSES. Fails if a dependency has a license that
# about.toml does not accept, such as the GPL. With --check, only does that.
#
# Needs jq, and the OpenTUI library that scripts/build-opentui.sh makes. Downloads
# cargo-about on Linux x64. Other systems need it on PATH, from
# `cargo install cargo-about --locked`.
#
# Usage: bash scripts/licenses.sh [--check]
set -euo pipefail

version=0.9.3
checksum=3ad1e94ea1e63d69d1961f4fb15ccbbe9575d906111f96d2cb4dce6df48f71b4

cd "$(dirname "$0")/.."

if [ "$(uname -sm)" = "Linux x86_64" ]; then
  name=cargo-about-$version-x86_64-unknown-linux-musl
  about=$PWD/vendor/$name/cargo-about
  if [ ! -x "$about" ]; then
    mkdir -p vendor
    archive=vendor/$name.tar.gz
    curl -fsSL --retry 5 --retry-all-errors -o "$archive" \
      "https://github.com/EmbarkStudios/cargo-about/releases/download/$version/$name.tar.gz"
    echo "$checksum  $archive" | sha256sum --check --quiet
    tar -xzf "$archive" -C vendor
    rm "$archive"
  fi
else
  about=cargo-about
fi

mkdir -p target
cargo fetch --locked --quiet
"$about" -L error generate --offline --locked --workspace --fail \
  --output-file target/crate-licenses about.hbs
if [ "${1:-}" = --check ]; then
  exit
fi

opentui=vendor/opentui-native/LICENSES
if [ ! -f "$opentui" ]; then
  echo "missing $opentui, run: bash scripts/build-opentui.sh" >&2
  exit 1
fi
output=target/THIRD_PARTY_LICENSES
metadata=$(cargo metadata --locked --offline --format-version 1)

# The source folder of a crate.
crate() {
  jq -er --arg name "$1" '.packages[] | select(.name == $name) | .manifest_path' <<< "$metadata" |
    head -n 1 | xargs dirname
}

# Adds the license files of C and C++ code or data that a crate bundles. cargo-about
# reads only the license of the crate itself.
bundled() {
  local title=$1 folder=$2 file
  shift 2
  printf '\n%s\n%s\n' "$(printf '=%.0s' {1..80})" "$title"
  for file in "$@"; do
    printf '\n%s\n\n' "$(printf -- '-%.0s' {1..80})"
    cat "$folder/$file"
  done
}

qpdf=$(crate qpdf-sys)
libwebp=$(crate libwebp-sys)
libdeflate=$(crate libdeflate-sys)
mozjpeg=$(crate mozjpeg-rs)
fonts=$(crate hayro-font)
cmaps=$(crate hayro-cmap)

{
  cat << 'EOF'
Ciut contains the software below. Ciut itself has the MIT license, in LICENSE.
The Rust standard library is also part of Ciut. Its licenses are in
RUST_LICENSES.html.

Ciut does not contain FFmpeg or yt-dlp. It starts the ones that you installed.

This software is based in part on the work of the Independent JPEG Group.
EOF
  bundled "qpdf" "$qpdf/qpdf" NOTICE.md LICENSE.txt
  bundled "zlib" "$qpdf/zlib" LICENSE
  bundled "IJG JPEG library" "$qpdf/jpeg" README
  bundled "libwebp" "$libwebp/vendor" COPYING PATENTS
  bundled "libdeflate" "$libdeflate/libdeflate" COPYING
  bundled "mozjpeg and libjpeg-turbo, ported to Rust" "$mozjpeg" THIRD-PARTY-LICENSES
  bundled "Fonts from PDFium" "$fonts/assets" LICENSE_FOXIT
  bundled "Character maps from Adobe" "$cmaps/assets" LICENSE.txt
  bundled "OpenTUI native library, without FFmpeg" . "$opentui"
  cat target/crate-licenses
} > "$output.part"
mv "$output.part" "$output"
echo "Wrote $output"
