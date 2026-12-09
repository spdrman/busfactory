#!/usr/bin/env bash
# Fails when an include_str!, include_bytes! or include! in a publishable crate climbs out of the crate.
# `cargo package` ships only the crate's own folder, so such a file is missing from the tarball and the
# verifying build fails (this is what stopped busfactory-provider, 17 errors). Runs from anywhere in the
# checkout, needs only bash and perl (no cargo), and is run by the lint job of release-verify.yml.
#
#   tools/release-gate/check-include-paths.sh
#
# Scans crates/*/src/**/*.rs and crates/*/build.rs of every crate that is not `publish = false`. An
# inline `#[cfg(test)] mod name { ... }` ends the scan of that file: cargo's verify build does not compile
# test code, and the test modules end their files. Files under tests/ are not scanned for the same reason.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

bad=0
for manifest in crates/*/Cargo.toml; do
  crate=${manifest%/Cargo.toml}
  grep -Eq '^publish *= *false' "$manifest" && continue
  while IFS= read -r f; do
    perl -0777 -e '
      my ($file, $crate) = @ARGV;
      open(my $fh, "<", $file) or die "$file: $!";
      my $s = do { local $/; <$fh> };
      $s =~ s/\n#\[cfg\(test\)\]\s*\n\s*mod \w+\s*\{.*\z//s;   # an inline test module (they end their files) is not built by cargo package
      $s =~ s{//[^\n]*}{}g;                    # comments (and doc comments) may name the macros
      (my $dir = $file) =~ s{/[^/]*\z}{};
      my $bad = 0;
      while ($s =~ /\binclude(?:_str|_bytes)?!\s*\(\s*((?:[^()]|\((?:[^()]|\([^()]*\))*\))*)\)/g) {
        my $arg = $1;
        my $path;
        if ($arg =~ /\A"([^"]*)"\s*\z/) { $path = $1 }
        elsif ($arg =~ /OUT_DIR/ && $arg !~ /CARGO_MANIFEST_DIR/) { next }
        else {
          print "$file: include with a computed path ($arg), cannot tell it stays in the crate\n"; $bad = 1; next;
        }
        my @out;
        for my $p (split m{/}, "$dir/$path") {
          next if $p eq "" || $p eq ".";
          if ($p eq "..") { pop @out } else { push @out, $p }
        }
        my $norm = join "/", @out;
        if (index($norm, "$crate/") != 0) { print "$file: include of \"$path\" resolves to $norm, outside $crate\n"; $bad = 1 }
      }
      exit $bad;
    ' "$f" "$crate" || bad=1
  done < <(find "$crate/src" -name '*.rs'; [ ! -f "$crate/build.rs" ] || echo "$crate/build.rs")
done
if [ "$bad" = 1 ]; then
  echo "an include points outside its crate: move the file into the crate (cargo package does not ship it)" >&2
  exit 1
fi
echo "every include in the publishable crates stays inside its crate"
