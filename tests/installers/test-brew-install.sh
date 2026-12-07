#!/bin/sh
# Container entry for the Homebrew install test (issue #83): image homebrew/brew, runs as the
# linuxbrew user. Builds fake release archives with the real layout (busfactory-<target>/busfactory plus
# LICENSE and README.md), renders the formula against them, taps it locally and runs brew
# install, brew test, busfactory version and brew audit --strict.
#
#   FORMULA=path/to/busfactory.rb   skip the render and install this formula as is (it must point at
#                              a reachable release, e.g. the committed one against the real v0.1.0)
set -eu

here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../.." && pwd)
t=$(mktemp -d)
version=0.1.0
export HOMEBREW_NO_AUTO_UPDATE=1 HOMEBREW_NO_INSTALL_FROM_API=1 HOMEBREW_NO_ANALYTICS=1

brew tap-new --no-git spdrman/busfactory >/dev/null
tap=$(brew --repository spdrman/busfactory)
mkdir -p "$tap/Formula"

if [ -n "${FORMULA:-}" ]; then
  cp "$FORMULA" "$tap/Formula/busfactory.rb"
else
  rel=$t/release/v$version
  mkdir -p "$rel"
  : >"$t/SHA256SUMS"
  for target in aarch64-apple-darwin x86_64-apple-darwin aarch64-unknown-linux-gnu x86_64-unknown-linux-musl; do
    pkg=$t/pkg/busfactory-$target
    mkdir -p "$pkg"
    echo LICENSE >"$pkg/LICENSE"
    echo README >"$pkg/README.md"
    cat >"$pkg/busfactory" <<SCRIPT
#!/bin/sh
case "\$1" in
  version) echo "busfactory $version $target" ;;
  completions) # like the real CLI: exactly one positional shell, no flags
    case "\$2" in bash|zsh|fish) [ \$# -eq 2 ] && echo "# $target completions for \$2" ;; *) exit 2 ;; esac ;;
  *) exit 2 ;;
esac
SCRIPT
    chmod 755 "$pkg/busfactory"
    tar -czf "$rel/busfactory-$target.tar.gz" -C "$t/pkg" "busfactory-$target"
    (cd "$rel" && sha256sum "busfactory-$target.tar.gz") >>"$t/SHA256SUMS"
  done
  sh "$repo/packaging/homebrew/render-formula.sh" "$version" "$t/SHA256SUMS" "$tap/Formula/busfactory.rb" >/dev/null
  # Point the download URLs at the fake release on disk.
  sed -i "s#https://github.com/spdrman/busfactory/releases/download#file://$t/release#" "$tap/Formula/busfactory.rb"
  grep -q "file://$t/release" "$tap/Formula/busfactory.rb" || { echo "FAIL: url rewrite did not apply"; exit 1; }
fi

echo "# brew install"
brew install spdrman/busfactory/busfactory
echo "# brew test"
brew test spdrman/busfactory/busfactory
echo "# busfactory version"
out=$(busfactory version)
echo "$out"
case $out in *"busfactory $version"*) ;; *) echo "FAIL: unexpected busfactory version output"; exit 1 ;; esac
echo "# completions installed"
ls "$(brew --prefix)/etc/bash_completion.d/busfactory" "$(brew --prefix)/share/zsh/site-functions/_busfactory" "$(brew --prefix)/share/fish/vendor_completions.d/busfactory.fish"
echo "# brew audit --strict"
brew audit --strict --formula spdrman/busfactory/busfactory
echo "# brew install: ok"
