#!/usr/bin/env bash
# Two properties of the finalize job in release.yml that a review found missing:
#  1. its `if:` starts with !cancelled(). The `tap` job is skipped unless HOMEBREW_TAP_REPO is set, and an
#     `if:` without a status function gets an implicit success(), which is false when a need was skipped,
#     so without it finalize never runs in the default setup.
#  2. it never pushes to `release`: a required status check on that branch rejects the push of a commit that
#     has not passed it, and the workflow token cannot bypass that. The formulae go on main.
#
#   tools/release-gate/check-finalize.sh [path/to/release.yml]
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
file=${1:-.github/workflows/release.yml}
perl -0777 -e '
  my $s = do { local $/; <> };
  $s =~ /\n  finalize:\n(.*?)(?=\n  \S|\z)/s or die "no finalize job\n";
  my $job = $1;
  my $bad = 0;
  if ($job !~ /\n    if: >-\s*\n\s*!cancelled\(\) &&/) { print "finalize: the if: does not start with !cancelled() &&\n"; $bad = 1 }
  if ($job =~ /git push[^\n]*refs\/heads\/release\b/) { print "finalize: pushes to release\n"; $bad = 1 }
  exit $bad;
' "$file"
echo "finalize: !cancelled() first, no push to release"
