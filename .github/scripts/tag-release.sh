#!/usr/bin/env bash
# Tag this main commit and start its release when the workspace version has no
# tag yet. Safe to rerun: a tag on another commit means the version is released.
set -euo pipefail
repo=${GITHUB_REPOSITORY:?}
sha=${GITHUB_SHA:?}
version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml)
[[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || { echo '::error::the workspace version is not X.Y.Z' >&2; exit 1; }
tag=v$version
# matching-refs answers an empty list, not 404, for a missing tag.
existing=$(gh api "repos/$repo/git/matching-refs/tags/$tag" --jq ".[] | select(.ref == \"refs/tags/$tag\") | .ref")
if [[ -z $existing ]]; then
  latest=$(gh api "repos/$repo/releases/latest" --jq .tag_name)
  [[ $(printf '%s\n' "$latest" "$tag" | sort -V | tail -1) == "$tag" ]] ||
    { echo "::error::$tag is older than the latest release $latest" >&2; exit 1; }
  object=$(gh api "repos/$repo/git/tags" -f tag="$tag" -f message="$tag" -f object="$sha" -f type=commit --jq .sha)
  gh api "repos/$repo/git/refs" -f ref="refs/tags/$tag" -f sha="$object" --silent
elif [[ $(gh api "repos/$repo/commits/$tag" --jq .sha) != "$sha" ]]; then
  echo "$tag already exists"
  exit 0
fi
runs=$(gh api "repos/$repo/actions/workflows/release.yml/runs?branch=$tag&per_page=1" --jq .total_count)
if [[ $runs == 0 ]]; then
  gh api "repos/$repo/actions/workflows/release.yml/dispatches" -f ref="$tag" --silent
  echo "started the release of $tag"
fi
