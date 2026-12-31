#!/usr/bin/env bash
set -euo pipefail

# Run tag-release.sh against a stub gh that logs every write.
dir=$(mktemp -d)
trap 'rm -rf "$dir"' EXIT
cat > "$dir/gh" <<'STUB'
#!/usr/bin/env bash
case "$2" in
  */matching-refs/*) printf '%s' "$EXISTING" ;;
  */releases/latest) echo "$LATEST" ;;
  */commits/*) echo "$TAGGED" ;;
  */runs?*) echo "$RUNS" ;;
  *) echo "${2##*/} $*" >> "$LOG"; echo object ;;
esac
STUB
chmod +x "$dir/gh"
version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml)
check() { # expected writes, then the environment
  local want=$1 got
  shift
  : > "$dir/log"
  env PATH="$dir:$PATH" LOG="$dir/log" GITHUB_REPOSITORY=o/r GITHUB_SHA=new \
    EXISTING= LATEST=v0.1.0 TAGGED=old RUNS=0 "$@" bash .github/scripts/tag-release.sh >/dev/null 2>&1 || echo failed >> "$dir/log"
  got=$(cut -d' ' -f1 "$dir/log" | paste -sd' ')
  [[ $got == "$want" ]] || { echo "want '$want', got '$got' for $*" >&2; exit 1; }
}
check 'tags refs dispatches'
check '' EXISTING="refs/tags/v$version"
check dispatches EXISTING="refs/tags/v$version" TAGGED=new
check '' EXISTING="refs/tags/v$version" TAGGED=new RUNS=1
check failed LATEST=v999.0.0
