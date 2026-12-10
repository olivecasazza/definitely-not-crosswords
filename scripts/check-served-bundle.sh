#!/usr/bin/env bash
# Check that a deployed site can boot: every file the app loads answers 200,
# and a missing asset can never be cached at the edge.
#
#   scripts/check-served-bundle.sh BASE_URL [SAMPLES]
#
# 1. Reads the live shell, finds /_assets/<16-hex>/crossword-web.js, and from
#    that glue every module it imports (./snippets/...) plus the wasm. Each is
#    fetched SAMPLES times (default 5) with a browser's headers: a module
#    request is what 404'd after #392 while plain curl of the glue was fine.
#    A poisoned edge entry splits by PoP, hence several samples.
# 2. Requests a never-existing asset and requires `Cache-Control: no-store`.
#    "Not immutable" was the old bar; a 404 without the header still sat in
#    Cloudflare for its default TTL and blanked the app after a deploy (#394).
#
# Exit 1 on any failure, with one ::error:: line each (GitHub annotations).
set -uo pipefail

base="${1:?usage: check-served-bundle.sh BASE_URL [SAMPLES]}"
base="${base%/}"
samples="${2:-5}"
origin="$base"
fail=0
err() { echo "::error::$*"; fail=1; }

browser_get() {
  # $1 url, $2 Sec-Fetch-Dest. Prints "<status> <cf-cache-status>".
  curl -sS -o /dev/null --max-time 60 -D - \
    -H 'Accept-Encoding: gzip, deflate, br, zstd' \
    -H "Sec-Fetch-Dest: $2" -H 'Sec-Fetch-Mode: cors' -H "Origin: $origin" \
    -H 'User-Agent: Mozilla/5.0 (crosswords served-bundle check)' \
    "$1" 2>/dev/null |
    awk 'tolower($1) ~ /^http\// {s=$2} tolower($1)=="cf-cache-status:" {c=$2} END {print s+0, (c ? c : "-")}' |
    tr -d '\r'
}

index="$(curl -fsS --max-time 30 "$base/")" || { err "$base/ unreachable"; exit 1; }
# Anchored to the real hash shape: the shell's boot-card CSS comment carries a
# `/_assets/<64-hex>/…` example above the real <script> tag.
glue="$(printf '%s' "$index" | grep -o '/_assets/[0-9a-f]\{16\}/crossword-web\.js' | head -1 || true)"
[ -n "$glue" ] || { err "no /_assets/<16-hex>/crossword-web.js in $base/ (bundle layout changed; update this check)"; exit 1; }
dir="$(dirname "$glue")"

glue_js="$(curl -fsS --max-time 60 "$base$glue")" || { err "$base$glue unreachable"; exit 1; }
mapfile -t modules < <(printf '%s' "$glue_js" | grep -o "\./snippets/[^'\"]*\.js" | sed 's#^\./##' | sort -u)
[ "${#modules[@]}" -gt 0 ] || err "no ./snippets/ imports found in $glue (bundle layout changed; update this check)"

check() {
  local url="$1" dest="$2" bad=0 seen=""
  for _ in $(seq 1 "$samples"); do
    read -r code cache < <(browser_get "$url" "$dest")
    seen="$seen $code/$cache"
    [ "$code" = 200 ] || bad=$((bad + 1))
  done
  if [ "$bad" -gt 0 ]; then
    err "$url: non-200 in $bad/$samples samples [$seen ] — visitors at that PoP get 'Couldn't load the app'"
  else
    echo "ok  $url ($samples x 200)"
  fi
}

check "$base$glue" script
check "$base$dir/crossword-web_bg.wasm" empty
for m in "${modules[@]}"; do
  check "$base$dir/$m" script
done

probe="/_assets/$(head -c 8 /dev/urandom | od -An -tx1 | tr -d ' \n')/crossword-web.js"
hdrs="$(curl -sS -D - -o /dev/null --max-time 60 "$base$probe" 2>/dev/null | tr -d '\r')"
code="$(printf '%s\n' "$hdrs" | awk 'tolower($1) ~ /^http\// {print $2}' | tail -1)"
cc="$(printf '%s\n' "$hdrs" | awk -F': ' 'tolower($1)=="cache-control" {print $2}' | tail -1)"
if [ "$code" != 404 ]; then
  err "$base$probe answered ${code:-nothing}, want 404"
elif [ "$cc" != no-store ]; then
  err "$base$probe 404 carries Cache-Control '${cc:-<none>}', want 'no-store' — the edge will cache a missing asset and blank the app after a deploy (#394)"
else
  echo "ok  missing asset -> 404, Cache-Control: no-store"
fi

exit "$fail"
