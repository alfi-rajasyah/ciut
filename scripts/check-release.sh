#!/usr/bin/env bash
# Check that a release build has no FFmpeg code, needs nothing that a clean
# system does not have, and can compress files.
#
# Usage: bash scripts/check-release.sh <path to ciut>
set -euo pipefail

ciut=$(cd "$(dirname "$1")" && pwd)/$(basename "$1")
root=$(cd "$(dirname "$0")/.." && pwd)

fail() {
  echo "$1" >&2
  exit 1
}

# FFmpeg puts these names in every build of its libraries.
if grep -aqE 'Lavc[0-9]|Lavf[0-9]|avcodec_open2|libavcodec license' "$ciut"; then
  fail "the build contains FFmpeg"
fi

case "$(uname -s)" in
  Linux)
    libraries=$(objdump -p "$ciut" | awk '$1 == "NEEDED" { print $2 }')
    extra=$(grep -vE '^(lib(c|m|dl|rt|pthread|gcc_s|stdc\+\+)|ld-linux.*)\.so' <<< "$libraries" || true)
    # Debian 10, Ubuntu 20.04, and RHEL 8 have these or later versions.
    symbols=$(objdump -T "$ciut")
    newest_glibc=$(grep -oE 'GLIBC_[0-9.]+' <<< "$symbols" | sort -uV | tail -n 1)
    newest_glibcxx=$(grep -oE 'GLIBCXX_[0-9.]+' <<< "$symbols" | sort -uV | tail -n 1)
    echo "needs $newest_glibc and $newest_glibcxx"
    printf '%s\n' "$newest_glibc" GLIBC_2.28 | sort -CV || fail "needs a newer glibc than 2.28"
    printf '%s\n' "$newest_glibcxx" GLIBCXX_3.4.25 | sort -CV || fail "needs a newer libstdc++ than GCC 8"
    ;;
  Darwin)
    libraries=$(otool -L "$ciut" | awk 'NR > 1 { print $1 }')
    extra=$(grep -vE '^(/usr/lib/|/System/Library/)' <<< "$libraries" || true)
    minimum=$(otool -l "$ciut" | awk '$1 == "minos" { print $2 }')
    [ "$minimum" = 13.0 ] || fail "needs macOS $minimum"
    ;;
  *)
    libraries=$(grep -aoiE '(vcruntime|msvcp|concrt|libstdc|libgcc|libwinpthread|opentui)[a-z0-9_+-]*\.dll' "$ciut" || true)
    extra=$libraries
    ;;
esac
echo "libraries: ${libraries//$'\n'/ }"
[ -z "$extra" ] || fail "needs libraries that a clean system may not have: $extra"

folder=$(mktemp -d)
trap 'rm -rf "$folder"' EXIT
cd "$folder"
cp "$root/corpus/images/baseline.jpg" "$root/corpus/images/rgb.png" "$root/crates/ciut-tui/tests/data/locked.pdf" .
"$ciut" --version
"$ciut" compress baseline.jpg rgb.png
"$ciut" convert rgb.png --to avif
"$ciut" convert rgb.png --to webp
printf 'rahasia\n' | "$ciut" unlock locked.pdf --password-stdin -o open.pdf
"$ciut" merge open.pdf open.pdf -o both.pdf
"$ciut" compress both.pdf
ls -l
