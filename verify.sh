#!/usr/bin/env bash
# Entry point of action.yml.
set -euo pipefail

case $ON_UNVERIFIED in
  run-ci | fail) ;;
  *) echo '::error::on-unverified must be run-ci or fail' >&2; exit 2 ;;
esac

if [[ -z $BINARY ]]; then
  case $RUNNER_OS-$RUNNER_ARCH in
    Linux-X64) target=x86_64-unknown-linux-musl ;;
    macOS-ARM64) target=aarch64-apple-darwin ;;
    macOS-X64) target=x86_64-apple-darwin ;;
    *) echo "::error::no treewitness release for $RUNNER_OS $RUNNER_ARCH" >&2; exit 2 ;;
  esac
  source=HikaruEgashira/treewitness
  tag=v$(sed -n 's/^version = "\(.*\)"$/\1/p' "$GITHUB_ACTION_PATH/Cargo.toml")
  dir=$(mktemp -d "$RUNNER_TEMP/treewitness.XXXXXX")
  BINARY=$dir/treewitness-$target
  gh release download "$tag" --repo "$source" --pattern "treewitness-$target" --dir "$dir"
  gh attestation verify "$BINARY" --repo "$source" --source-ref "refs/tags/$tag" \
    --signer-workflow "$source/.github/workflows/release.yml" >/dev/null
  chmod +x "$BINARY"
fi

status=0
result=$("$BINARY" verify --attestations "$ATTESTATIONS" --policy "$POLICY" --commit "$TARGET") || status=$?
[[ $status == 0 || $status == 3 ]] || exit "$status"

jq . <<<"$result"
{
  echo "result=$(jq -c . <<<"$result")"
  echo "verified=$(jq -r .verified <<<"$result")"
  echo "level=$(jq -r '.level // ""' <<<"$result")"
} >>"$GITHUB_OUTPUT"
if [[ $status == 3 && $ON_UNVERIFIED == fail ]]; then
  echo '::error::no acceptable test result for this commit' >&2
  exit 1
fi
