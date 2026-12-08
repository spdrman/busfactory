#!/bin/sh
# Builds the unsigned preview packages of the desktop app (#317), with their checksums and a
# provenance record. No signing, no notarisation, no updater.
#
#   sh tools/desktop/package.sh <bundles> <out dir>
#     Linux (inside desktop/Dockerfile.linux):  sh tools/desktop/package.sh deb,appimage out
#     macOS (native, from a clean checkout):    sh tools/desktop/package.sh app,dmg out
#
# SOURCE_COMMIT and SOURCE_TREE name the sources when the tree has no .git (a copy in a volume).
set -eu
bundles=${1:?bundles, for example deb or app,dmg}
mkdir -p "${2:?output directory}"
out=$(cd "$2" && pwd)
cd "$(dirname "$0")/../.."
root=$(pwd)

if [ -z "${SOURCE_COMMIT:-}" ]; then
  git diff --quiet HEAD -- || { echo "package.sh: commit or stash first, a package names its commit" >&2; exit 1; }
  SOURCE_COMMIT=$(git rev-parse HEAD)
  # The id tools/release-attest keys on: the top level tree without release-attest/.
  SOURCE_TREE=$(git ls-tree -z HEAD | perl -0ne 'print unless /\A\d+ \w+ [0-9a-f]+\trelease-attest\0\z/' | git mktree -z)
fi
sha() { if command -v sha256sum >/dev/null 2>&1; then sha256sum "$@"; else shasum -a 256 "$@"; fi; }

( cd shared-ui && npm ci --no-audit --no-fund && npm run build )
( cd desktop && npm ci --no-audit --no-fund )
node tools/desktop/licences.mjs
triple=$(cd desktop/src-tauri && rustc -vV | sed -n 's/^host: //p')
node tools/desktop/notices.mjs "$triple" > desktop/THIRD-PARTY-NOTICES.txt

target=${CARGO_TARGET_DIR:-$root/desktop/src-tauri/target}
rm -rf "$target/release/bundle"
( cd desktop && CARGO_TARGET_DIR="$target" npx tauri build --config src-tauri/tauri.bundle.conf.json --bundles "$bundles" -- --locked )

# Nothing here is signed, so every file name says what it is.
find "$target/release/bundle" -type f \( -name '*.deb' -o -name '*.AppImage' -o -name '*.dmg' \) -exec sh -c '
  out=$1; shift
  for f; do name=${f##*/}; cp "$f" "$out/${name%.*}_unsigned-preview.${name##*.}"; done' sh "$out" {} +
# A .app is a directory, so it travels as a tarball.
for app in "$target"/release/bundle/macos/*.app; do
  [ -d "$app" ] || continue
  tar -czf "$out/$(basename "$app" .app | tr ' ' '_')_unsigned-preview.app.tar.gz" -C "$(dirname "$app")" "$(basename "$app")"
done
cp desktop/THIRD-PARTY-NOTICES.txt "$out/"

cd "$out"
files=$(find . -type f ! -name SHA256SUMS ! -name provenance.json | sed 's|^\./||' | LC_ALL=C sort)
[ -n "$files" ] || { echo "package.sh: no artefacts" >&2; exit 1; }
# shellcheck disable=SC2086  # the names tauri writes may hold spaces, so split on newlines only
( IFS='
'; sha $files ) > SHA256SUMS
{
  printf '{\n  "signed": false,\n'
  printf '  "source_commit": "%s",\n  "source_tree": "%s",\n' "$SOURCE_COMMIT" "${SOURCE_TREE:-unknown}"
  printf '  "built_at": "%s",\n' "$(date -u +%Y-%m-%dT%H:%M:%SZ)"
  printf '  "host": "%s",\n' "$triple"
  printf '  "rustc": "%s",\n' "$(cd "$root/desktop/src-tauri" && rustc --version)"
  printf '  "node": "%s",\n' "$(node --version)"
  printf '  "tauri_cli": "%s",\n' "$(cd "$root/desktop" && npx tauri --version)"
  printf '  "lockfiles_sha256": {\n'
  printf '    "desktop/src-tauri/Cargo.lock": "%s",\n' "$(sha "$root/desktop/src-tauri/Cargo.lock" | cut -d' ' -f1)"
  printf '    "desktop/package-lock.json": "%s",\n' "$(sha "$root/desktop/package-lock.json" | cut -d' ' -f1)"
  printf '    "shared-ui/package-lock.json": "%s"\n' "$(sha "$root/shared-ui/package-lock.json" | cut -d' ' -f1)"
  printf '  },\n'
  # The AppImage tools tauri downloads at build time are not pinned by any lockfile, so record them.
  printf '  "downloaded_build_tools_sha256": {'
  sep=''
  for tool in "${XDG_CACHE_HOME:-$HOME/.cache}"/tauri/*; do
    [ -f "$tool" ] || continue
    printf '%s\n    "%s": "%s"' "$sep" "$(basename "$tool")" "$(sha "$tool" | cut -d' ' -f1)"
    sep=','
  done
  printf '\n  }\n}\n'
} > provenance.json
cat SHA256SUMS provenance.json
