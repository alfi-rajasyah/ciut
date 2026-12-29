#!/usr/bin/env bash
# Test scripts/install.sh with a server on this computer and a temporary home
# folder. The release does not have to be public.
#
# Needs Python 3. Usage: bash scripts/test-install.sh <folder with release files>
set -euo pipefail

files=$(cd "$1" && pwd)
folder=$(mktemp -d)
server=
trap '[ -z "$server" ] || kill "$server"; rm -rf "$folder"' EXIT

fail() {
  echo "FAILED: $1" >&2
  exit 1
}

cp -R "$files" "$folder/release"
# Port 0 lets the system choose a free port, which the server prints.
python3 -u -m http.server 0 --bind 127.0.0.1 --directory "$folder/release" > "$folder/server.log" 2>&1 &
server=$!
for _ in {1..100}; do
  port=$(sed -n 's/^Serving HTTP on .* port \([0-9]*\) .*/\1/p' "$folder/server.log")
  [ -z "$port" ] || break
  sleep 0.1
done
[ -n "$port" ] || fail "the server did not start"

home=$folder/home
mkdir "$home"
# Runs the script as in `curl ... | sh`, with only the given variables.
install() {
  curl -fsS --noproxy '*' "http://127.0.0.1:$port/install.sh" |
    env -i PATH=/usr/bin:/bin:/usr/sbin:/sbin HOME="$home" CIUT_DOWNLOAD_URL="http://127.0.0.1:$port" "$@" sh
}

install SHELL=/bin/zsh
"$home/.local/bin/ciut" --version
grep -qF "export PATH=\"$home/.local/bin:\$PATH\"" "$home/.zshrc" || fail "PATH is not set for zsh"

install SHELL=/bin/zsh
[ "$(grep -c 'export PATH' "$home/.zshrc")" = 1 ] || fail "an update sets PATH twice"

install SHELL=/bin/bash
settings=.bashrc
[ "$(uname -s)" != Darwin ] || settings=.bash_profile
found=$(env -i HOME="$home" PATH=/usr/bin:/bin bash -c ". \"\$HOME/$settings\" && command -v ciut")
[ "$found" = "$home/.local/bin/ciut" ] || fail "bash does not find ciut"

install SHELL=/usr/bin/fish
[ -f "$home/.config/fish/conf.d/ciut.fish" ] || fail "PATH is not set for fish"

install CIUT_INSTALL_DIR="$home/other folder" CIUT_NO_MODIFY_PATH=1 SHELL=/bin/sh
"$home/other folder/ciut" --version
[ ! -e "$home/.profile" ] || fail "CIUT_NO_MODIFY_PATH does not work"

# A damaged download must not replace the installed program.
echo "installed before" > "$home/.local/bin/ciut"
for archive in "$folder/release"/*.tar.gz; do
  echo damaged >> "$archive"
done
if install SHELL=/bin/zsh; then
  fail "a damaged download was installed"
fi
[ "$(cat "$home/.local/bin/ciut")" = "installed before" ] || fail "a damaged download replaced the program"

rm "$folder/release/SHA256SUMS"
if install SHELL=/bin/zsh; then
  fail "a download without checksums was installed"
fi
[ "$(ls -A "$home/.local/bin")" = ciut ] || fail "the script left files behind"
echo "All install tests passed"
