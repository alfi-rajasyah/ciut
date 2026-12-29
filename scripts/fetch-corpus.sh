#!/usr/bin/env bash
# Downloads the test files listed in corpus/manifest.csv to corpus/files/.
set -euo pipefail

cd "$(dirname "$0")/../corpus"

checksum() {
  if command -v sha256sum >/dev/null; then sha256sum "$1"; else shasum -a 256 "$1"; fi | cut -d ' ' -f 1
}

tail -n +2 manifest.csv | while IFS=, read -r path url _ sha256; do
  # Small files that Ciut made are in Git and have no URL.
  if [ -z "$url" ]; then
    continue
  fi
  file="files/$path"
  if [ -f "$file" ] && [ "$(checksum "$file")" = "$sha256" ]; then
    continue
  fi
  mkdir -p "$(dirname "$file")"
  curl -fsSL --retry 5 --retry-all-errors -o "$file.part" "$url"
  if [ "$(checksum "$file.part")" != "$sha256" ]; then
    rm "$file.part"
    echo "Checksum mismatch: $path" >&2
    exit 1
  fi
  mv "$file.part" "$file"
  echo "$path"
done
