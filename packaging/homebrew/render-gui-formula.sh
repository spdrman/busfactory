#!/bin/sh
# Render the busfactory-gui formula (CLI plus desktop GUI) from its template and the checksum of the
# desktop archive.
#
#   packaging/homebrew/render-gui-formula.sh <version> <sums file> [output]
#
# The sums file is sha256sum output that lists busfactory-desktop-aarch64-apple-darwin.tar.gz (SHA256SUMS of a
# release will do). The output defaults to Formula/busfactory-gui.rb at the repo root.
set -eu

if [ $# -lt 2 ] || [ $# -gt 3 ]; then
  echo "usage: $0 <version> <sums file> [output]" >&2
  exit 2
fi
version=${1#v}
sums=$2
here=$(cd "$(dirname "$0")" && pwd)
out=${3:-$here/../../Formula/busfactory-gui.rb}

# digits and dots, with an optional -prerelease: nothing that could mean anything to sed
if ! printf '%s\n' "$version" | grep -Eq '^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.]+)?$'; then
  echo "render-gui-formula: bad version '$1'" >&2
  exit 2
fi
[ -r "$sums" ] || { echo "render-gui-formula: cannot read $sums" >&2; exit 2; }

sum=$(awk '{n=$2; sub(/^\*/, "", n)} n == "busfactory-desktop-aarch64-apple-darwin.tar.gz" {print $1; exit}' "$sums")
case $sum in
  *[!0-9a-f]* | "") echo "render-gui-formula: no valid sha256 for the desktop archive in $sums" >&2; exit 1 ;;
esac
[ ${#sum} -eq 64 ] || { echo "render-gui-formula: the sha256 is not 64 hex characters" >&2; exit 1; }

notice=$(mktemp)
stage=$(mktemp)
trap 'rm -f "$notice" "$stage"' EXIT
case $sum in *[1-9a-f]*) ;; *)
  printf '%s\n' '# PLACEHOLDER CHECKSUMS: the sha256 below is all zeros, do not publish this file.' >"$notice" ;;
esac

mkdir -p "$(dirname "$out")"
# Two steps through a file, so a sed that fails stops the script (set -e) before $out is touched.
sed -e "s/@VERSION@/$version/" -e "s/@SHA256_AARCH64_APPLE_DARWIN@/$sum/" "$here/busfactory-gui.rb.in" >"$stage"
sed -e '/^@NOTICE@$/{r '"$notice" -e 'd;}' "$stage" >"$out.tmp"
mv "$out.tmp" "$out"
echo "rendered $out for $version"
