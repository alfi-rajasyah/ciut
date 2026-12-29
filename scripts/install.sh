#!/bin/sh
# Install or update Ciut on Linux and macOS:
#
#   curl -fsSL https://github.com/alfi-rajasyah/ciut/releases/latest/download/install.sh | sh
#
# Settings, as environment variables of `sh`:
#   CIUT_VERSION         a version such as 1.0.0, instead of the latest one
#   CIUT_INSTALL_DIR     the folder for the program, instead of ~/.local/bin
#   CIUT_NO_MODIFY_PATH  set to 1 to leave the shell settings as they are
set -eu

main() {
  repository=https://github.com/alfi-rajasyah/ciut
  if [ -n "${CIUT_DOWNLOAD_URL:-}" ]; then
    # For tests with a local server.
    url=$CIUT_DOWNLOAD_URL
  elif [ -n "${CIUT_VERSION:-}" ]; then
    url=$repository/releases/download/v${CIUT_VERSION#v}
  else
    url=$repository/releases/latest/download
  fi

  name=ciut-$(platform)
  need curl
  need tar
  if [ -n "${CIUT_INSTALL_DIR:-}" ]; then
    folder=$CIUT_INSTALL_DIR
  else
    [ -n "${HOME:-}" ] || fail "HOME is not set. Set CIUT_INSTALL_DIR to the folder for Ciut."
    folder=$HOME/.local/bin
  fi
  case $folder in
    /*) ;;
    *) folder=$PWD/$folder ;;
  esac

  temporary=$(mktemp -d)
  trap 'rm -rf "$temporary"' EXIT
  trap 'exit 1' HUP INT TERM

  echo "Downloading $name..."
  download "$url/$name.tar.gz" "$temporary/$name.tar.gz"
  download "$url/SHA256SUMS" "$temporary/SHA256SUMS"
  expected=$(awk -v file="$name.tar.gz" '$2 == file { print $1 }' "$temporary/SHA256SUMS")
  [ -n "$expected" ] || fail "The release has no checksum for $name.tar.gz. Nothing was installed."
  actual=$(checksum "$temporary/$name.tar.gz")
  if [ "$actual" != "$expected" ]; then
    fail "The checksum of $name.tar.gz is wrong. Nothing was installed. Try again later."
  fi

  tar -xzf "$temporary/$name.tar.gz" -C "$temporary"
  version=$("$temporary/$name/ciut" --version) ||
    fail "Ciut does not start on this system. Nothing was installed."

  mkdir -p "$folder"
  # Replace the file in one step, so that a running Ciut keeps working.
  new=$folder/.ciut-new-$$
  trap 'rm -rf "$temporary" "$new"' EXIT
  cp "$temporary/$name/ciut" "$new"
  chmod 755 "$new"
  mv -f "$new" "$folder/ciut"
  echo "Installed $version in $folder"

  add_to_path
}

fail() {
  echo "$1" >&2
  exit 1
}

need() {
  command -v "$1" > /dev/null 2>&1 || fail "Ciut needs $1 to install. Install $1 and try again."
}

download() {
  curl -fsSL --retry 3 -o "$2" "$1" || fail "Could not download $1. Nothing was installed."
}

checksum() {
  if command -v sha256sum > /dev/null 2>&1; then
    sha256sum < "$1" | cut -d ' ' -f 1
  elif command -v shasum > /dev/null 2>&1; then
    shasum -a 256 < "$1" | cut -d ' ' -f 1
  else
    fail "Ciut needs sha256sum or shasum to check the download. Nothing was installed."
  fi
}

platform() {
  system=$(uname -s)
  machine=$(uname -m)
  case $system in
    Linux)
      os=linux
      if [ -n "$(find /lib /usr/lib -maxdepth 1 -name 'ld-musl-*' 2> /dev/null)" ] &&
        ! getconf GNU_LIBC_VERSION > /dev/null 2>&1; then
        fail "Ciut has no package for Linux systems with musl, such as Alpine."
      fi
      glibc=$(getconf GNU_LIBC_VERSION 2> /dev/null | cut -d ' ' -f 2)
      if [ -n "$glibc" ] && ! at_least "$glibc" 2 28; then
        fail "Ciut needs glibc 2.28 or later. This system has $glibc."
      fi
      ;;
    Darwin)
      os=macos
      release=$(sw_vers -productVersion)
      at_least "$release" 13 0 || fail "Ciut needs macOS 13 or later. This Mac has $release."
      # A terminal that runs in Rosetta reports x86_64 on Apple silicon.
      if [ "$(sysctl -n hw.optional.arm64 2> /dev/null || true)" = 1 ]; then
        machine=arm64
      fi
      ;;
    *) fail "This script installs Ciut on Linux and macOS, not on $system. For Windows, see $repository." ;;
  esac
  case $machine in
    x86_64 | amd64) echo "$os-x64" ;;
    arm64 | aarch64) echo "$os-arm64" ;;
    *) fail "Ciut has no package for $machine processors." ;;
  esac
}

# at_least 13.2.1 13 0
at_least() {
  major=${1%%.*}
  minor=${1#*.}
  [ "$minor" = "$1" ] && minor=0
  minor=${minor%%.*}
  [ "$major" -gt "$2" ] || { [ "$major" -eq "$2" ] && [ "$minor" -ge "$3" ]; }
}

add_to_path() {
  case :$PATH: in
    *":$folder:"*)
      echo "Run: ciut"
      return
      ;;
  esac

  if [ "${CIUT_NO_MODIFY_PATH:-}" = 1 ]; then
    echo "Add $folder to your PATH to run: ciut"
    return
  fi
  case $folder in
    # These characters would need quoting that differs between shells.
    *[\'\"\\\$\`]*)
      echo "Add $folder to your PATH to run: ciut"
      return
      ;;
  esac

  line="export PATH=\"$folder:\$PATH\""
  case $(basename "${SHELL:-sh}") in
    zsh) settings=${ZDOTDIR:-$HOME}/.zshrc ;;
    bash)
      settings=$HOME/.bashrc
      # On macOS, a terminal starts bash as a login shell, which does not read .bashrc.
      if [ "$(uname -s)" = Darwin ]; then
        settings=$HOME/.bash_profile
      fi
      ;;
    fish)
      settings=${XDG_CONFIG_HOME:-$HOME/.config}/fish/conf.d/ciut.fish
      line="fish_add_path \"$folder\""
      ;;
    *) settings=$HOME/.profile ;;
  esac
  if ! grep -qsF "$line" "$settings"; then
    if ! { mkdir -p "$(dirname "$settings")" && printf '\n# Ciut\n%s\n' "$line" >> "$settings"; } 2> /dev/null; then
      echo "Add $folder to your PATH to run: ciut"
      return
    fi
    echo "Added $folder to your PATH in $settings"
  fi
  echo "Open a new terminal, then run: ciut"
}

# The last line, so that a download that stops halfway runs nothing.
main
