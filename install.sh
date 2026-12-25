#!/bin/sh
# busfactory installer for macOS and Linux.
#
#   curl -fsSL https://raw.githubusercontent.com/spdrman/busfactory/main/install.sh | sh
#   sh install.sh --uninstall
#
# Options:  --uninstall  --gnu (glibc build on Linux)  --modify-path (append PATH to ~/.profile)
#
# Environment:
#   BUSFACTORY_VERSION         release to install, for example 0.1.0 (default: latest release)
#   BUSFACTORY_INSTALL_DIR     where the binary goes (default: $HOME/.local/bin)
#   BUSFACTORY_NO_MODIFY_PATH  set to 1 to never touch shell startup files, even with --modify-path
#   BUSFACTORY_LIBC            set to gnu to install the glibc build on Linux (same as --gnu)
#   BUSFACTORY_RELEASE_BASE    release URL prefix, only for tests (default: https://github.com/spdrman/busfactory/releases)
#
# Everything is inside main(), which runs on the last line, so a truncated download runs nothing.
# This script never reads, writes or sends a credential, token or key.

main() {
  set -eu

  base=${BUSFACTORY_RELEASE_BASE:-https://github.com/spdrman/busfactory/releases}
  dir=${BUSFACTORY_INSTALL_DIR:-${HOME:?HOME is not set}/.local/bin}
  version=${BUSFACTORY_VERSION:-}
  libc=${BUSFACTORY_LIBC:-musl}
  action=install
  modify_path=0

  say() { printf '%s\n' "busfactory-install: $*"; }
  fail() {
    printf '%s\n' "busfactory-install: error: $*" >&2
    exit 1
  }

  for arg in "$@"; do
    case $arg in
      --uninstall) action=uninstall ;;
      --gnu) libc=gnu ;;
      --modify-path) modify_path=1 ;;
      -h | --help)
        say "usage: install.sh [--uninstall] [--gnu] [--modify-path] (see the header of the script for the environment knobs)"
        return 0
        ;;
      *) fail "unknown option: $arg" ;;
    esac
  done

  if [ "$action" = uninstall ]; then
    if [ -e "$dir/busfactory" ]; then
      rm -f "$dir/busfactory"
      say "removed $dir/busfactory"
    else
      say "nothing to remove, $dir/busfactory does not exist"
    fi
    say "shell startup files are not edited by default, so there is nothing else to undo"
    return 0
  fi

  os=$(uname -s)
  arch=$(uname -m)
  case "$os/$arch" in
    Darwin/arm64 | Darwin/aarch64) target=aarch64-apple-darwin ;;
    Darwin/x86_64) target=x86_64-apple-darwin ;;
    Linux/x86_64 | Linux/amd64)
      if [ "$libc" = gnu ]; then target=x86_64-unknown-linux-gnu; else target=x86_64-unknown-linux-musl; fi
      ;;
    Linux/aarch64 | Linux/arm64)
      [ "$libc" = gnu ] || say "no musl build for aarch64, using the glibc build"
      target=aarch64-unknown-linux-gnu
      ;;
    *) fail "unsupported platform $os/$arch (supported: macOS arm64 and x86_64, Linux x86_64 and aarch64; Windows uses install.ps1)" ;;
  esac

  if command -v curl >/dev/null 2>&1; then
    fetch() { curl -fsSL -o "$2" "$1"; }
  elif command -v wget >/dev/null 2>&1; then
    fetch() { wget -q -O "$2" "$1"; }
  else
    fail "need curl or wget"
  fi

  if command -v sha256sum >/dev/null 2>&1; then
    sha256() { sha256sum "$1" | awk '{print $1}'; }
  elif command -v shasum >/dev/null 2>&1; then
    sha256() { shasum -a 256 "$1" | awk '{print $1}'; }
  else
    fail "need sha256sum or shasum"
  fi

  if [ -n "$version" ]; then
    url="$base/download/v${version#v}"
  else
    url="$base/latest/download"
  fi

  tmp=$(mktemp -d "${TMPDIR:-/tmp}/busfactory-install.XXXXXX")
  trap 'rm -rf "$tmp"' EXIT INT TERM

  archive="busfactory-$target.tar.gz"
  say "downloading $archive (${version:-latest})"
  fetch "$url/$archive" "$tmp/$archive" || fail "could not download $url/$archive"
  fetch "$url/SHA256SUMS" "$tmp/SHA256SUMS" || fail "could not download $url/SHA256SUMS"

  want=$(awk -v f="$archive" '{n=$2; sub(/^\*/, "", n)} n == f {print $1; exit}' "$tmp/SHA256SUMS")
  [ -n "$want" ] || fail "SHA256SUMS has no entry for $archive"
  got=$(sha256 "$tmp/$archive")
  [ "$got" = "$want" ] || fail "checksum mismatch for $archive (expected $want, got $got), nothing installed"
  say "sha256 ok"

  if command -v cosign >/dev/null 2>&1; then
    fetch "$url/$archive.sigstore.json" "$tmp/$archive.sigstore.json" || fail "could not download the cosign bundle"
    cosign verify-blob --bundle "$tmp/$archive.sigstore.json" \
      --certificate-identity-regexp 'https://github.com/spdrman/busfactory/' \
      --certificate-oidc-issuer https://token.actions.githubusercontent.com \
      "$tmp/$archive" >/dev/null 2>&1 || fail "cosign signature check failed for $archive, nothing installed"
    say "cosign signature ok"
  else
    say "cosign not found on PATH, skipping the signature check (the sha256 check still ran)"
  fi

  tar -xzf "$tmp/$archive" -C "$tmp" "busfactory-$target/busfactory" || fail "unexpected archive layout"
  mkdir -p "$dir"
  staged="$dir/.busfactory.new.$$"
  trap 'rm -rf "$tmp" "$staged"' EXIT INT TERM
  cp "$tmp/busfactory-$target/busfactory" "$staged"
  chmod 755 "$staged"
  if [ "$os" = Darwin ] && command -v codesign >/dev/null 2>&1 && ! codesign --verify "$staged" >/dev/null 2>&1; then
    codesign --force --sign - "$staged" >/dev/null 2>&1 || fail "could not sign $staged, nothing installed"
    codesign --verify "$staged" >/dev/null 2>&1 || fail "the signature of $staged does not verify, nothing installed"
  fi
  mv -f "$staged" "$dir/busfactory"
  say "installed $dir/busfactory"
  "$dir/busfactory" version 2>/dev/null || true

  case ":$PATH:" in
    *":$dir:"*) ;;
    *)
      if [ "$modify_path" = 1 ] && [ "${BUSFACTORY_NO_MODIFY_PATH:-}" != 1 ]; then
        # shellcheck disable=SC2016 # $PATH must stay literal in the profile line
        printf '\nexport PATH="%s:$PATH"\n' "$dir" >>"$HOME/.profile"
        say "added $dir to PATH in $HOME/.profile (open a new shell)"
      else
        say "$dir is not on your PATH. Add it with:"
        say "  export PATH=\"$dir:\$PATH\""
      fi
      ;;
  esac
}

main "$@"
