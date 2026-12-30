#!/usr/bin/env bash
# Print the changes of a version from CHANGELOG.md. Fails if the version is not
# there, or if it is not the version in Cargo.toml.
#
# Usage: bash scripts/release-notes.sh <tag, such as v1.0.0>
set -euo pipefail

cd "$(dirname "$0")/.."
version=${1#v}

cargo_version=$(sed -n '/^\[workspace.package\]/,/^\[/s/^version = "\(.*\)"/\1/p' Cargo.toml)
if [ "$version" != "$cargo_version" ]; then
  echo "the tag is $1, but the version in Cargo.toml is $cargo_version" >&2
  exit 1
fi

notes=$(awk -v heading="## [$version]" '
  index($0, "## [") == 1 || /^\[.*\]: / { found = index($0, heading) == 1; next }
  found
' CHANGELOG.md)
if [ -z "${notes//[[:space:]]/}" ]; then
  echo "CHANGELOG.md has no changes for $version" >&2
  exit 1
fi
printf '%s\n' "$notes"
