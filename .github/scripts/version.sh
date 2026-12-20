#!/usr/bin/env bash
# The release convention shared by Akulav's web-app repositories (see docs/RELEASING.md).
#
#   version.sh            check: the version file holds X.Y.Z and CHANGELOG.md's newest release is that version;
#                         prints the version
#   version.sh vX.Y.Z     release: the tag is v + the version file, and CHANGELOG.md has a "## [X.Y.Z] - YYYY-MM-DD"
#                         section; prints that section (the release notes)
#
# The version file is the first of VERSION, package.json ("version") or Cargo.toml ([package] version).
set -euo pipefail

fail() { echo "::error::$*" >&2; exit 1; }

if [ -f VERSION ]; then
  version="$(tr -d ' \r\n' < VERSION)"; source="VERSION"
elif [ -f package.json ]; then
  version="$(node -p "require('./package.json').version")"; source="package.json"
elif [ -f Cargo.toml ]; then
  version="$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n1)"; source="Cargo.toml"
else
  fail "No version file (VERSION, package.json or Cargo.toml)."
fi
[[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || fail "$source holds \"$version\", not a version like 1.2.3."
[ -f CHANGELOG.md ] || fail "CHANGELOG.md is missing."

# the newest released heading, skipping "## [Unreleased]"
latest="$(sed -n 's/^## \[\([0-9][0-9.]*\)\] - [0-9]\{4\}-[0-9]\{2\}-[0-9]\{2\}.*/\1/p' CHANGELOG.md | head -n1)"

if [ $# -eq 0 ]; then
  [ "$latest" = "$version" ] || fail "$source is $version but the newest CHANGELOG.md release is \"${latest:-none}\" (expected a \"## [$version] - YYYY-MM-DD\" heading)."
  echo "$version"
  exit 0
fi

tag="$1"
[ "$tag" = "v$version" ] || fail "Tag $tag does not match $source ($version): tag the commit as v$version."
notes="$(awk -v v="$version" '
  /^## / { if (found) exit; if (index($0, "## [" v "] - ") == 1) { found = 1; next } }
  found { print }
' CHANGELOG.md)"
[ -n "$(echo "$notes" | tr -d '[:space:]')" ] || fail "CHANGELOG.md has no \"## [$version] - YYYY-MM-DD\" section with notes."
printf '%s\n' "$notes"
