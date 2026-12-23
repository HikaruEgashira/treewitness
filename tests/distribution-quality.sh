#!/usr/bin/env bash
set -euo pipefail

# Exercise the same paginated check filter as the Linux distribution job.
sha=aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa
run=$(jq -nc --arg sha "$sha" '{id:1,head_sha:$sha,app:{id:6070083},name:"Treewitness",status:"completed",conclusion:"success"}')
verified() {
  jq -se --arg sha "$sha" -f .github/distribution-quality.jq >/dev/null
}
page() { jq -nc --argjson runs "$1" '{check_runs:$runs}'; }

page "[$run]" | verified
for change in '{"name":"Treewitness / local-quality"}' '{"head_sha":"other"}' '{"app":{"id":1}}' '{"status":"in_progress"}' '{"conclusion":"failure"}'; do
  other=$(jq -c --argjson change "$change" '. + $change + {id:2}' <<<"$run")
  if page "[$other]" | verified; then
    echo "Unexpected verification for $change" >&2
    exit 1
  fi
done
failed=$(jq -c '. + {id:2,conclusion:"failure"}' <<<"$run")
if { page "[$failed]"; page "[$run]"; } | verified; then
  echo "An older success masked the latest failure" >&2
  exit 1
fi
{ page "[]"; page "[$run]"; } | verified
