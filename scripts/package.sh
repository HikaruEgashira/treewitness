#!/usr/bin/env bash
set -euo pipefail
export TZ=UTC LC_ALL=C
binary=${1:?usage: package.sh PATH_TO_LINUX_BOOTSTRAP OUTPUT_ZIP}
output=${2:?missing output ZIP path}
mkdir -p "$(dirname "$output")"
output="$(cd "$(dirname "$output")" && pwd)/$(basename "$output")"
stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT
install -m 755 "$binary" "$stage/bootstrap"
touch -t 198001010000 "$stage/bootstrap"
(cd "$stage" && zip -X -q -9 deployment.zip bootstrap)
mv "$stage/deployment.zip" "$output"
