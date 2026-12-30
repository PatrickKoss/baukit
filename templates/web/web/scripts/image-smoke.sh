#!/bin/sh
# Builds the web image, runs it read-only as uid 101 without capabilities and checks its routes,
# headers and runtime config. Then checks that a missing or unsafe BAUKIT_WEB_API_URL stops the
# start. Required values other than URLs, Clerk keys and the WorkOS client id come from BAUKIT_WEB_<NAME> in the caller's
# environment. Works for a Vite build and for an Expo web export behind the same nginx files.
# Before the build it asks the registry for the images that the Dockerfile names, with retries,
# because BuildKit fails the whole build with the first reset connection there.
# Usage: sh web/scripts/image-smoke.sh [APP_DIR [DOCKERFILE [NGINX_DIR]]]
# The paths are relative to the product root and default to web, APP_DIR/Dockerfile and APP_DIR/nginx.
set -eu

root=$(cd "$(dirname "$0")/../.." && pwd)
web="$root/${1:-web}"
dockerfile="$root/${2:-${1:-web}/Dockerfile}"
spec="$root/${3:-${1:-web}/nginx}/runtime-values.conf"
run_id="$$-$(od -An -N4 -tx1 /dev/urandom | tr -d '[:space:]')"
tag="baukit-web-smoke:$run_id"
api_url=https://api.smoke.example.test/v1
api_origin=https://api.smoke.example.test
posthog_host=https://posthog.smoke.example.test
work=$(mktemp -d)
: >"$work/containers"

# A session of its own keeps the next Ctrl-C at the terminal away from the docker client, which stops
# at a signal even when its parent ignores it, see
# https://pkg.go.dev/os/signal#hdr-Default_behavior_of_signals_in_Go_programs
in_own_session() {
    python3 -c 'import os, sys; os.setsid(); os.execvp(sys.argv[1], sys.argv[1:])' "$@"
}
cleanup() {
    trap '' HUP INT TERM
    if [ -f "$work/containers" ]; then
        while read -r container; do
            in_own_session docker rm --force --volumes "$container" >/dev/null 2>&1 || true
        done <"$work/containers"
    fi
    in_own_session docker image rm -f "$tag" >/dev/null 2>&1 || true
    rm -rf "$work"
}
cleanup_and_exit() {
    cleanup
    trap - EXIT
    exit "$1"
}
trap cleanup EXIT
trap 'cleanup_and_exit 129' HUP
trap 'cleanup_and_exit 130' INT
trap 'cleanup_and_exit 143' TERM

fail() {
    printf 'image smoke: %s\n' "$1" >&2
    exit 1
}

for file in "$web/package.json" "$dockerfile" "$spec"; do
    [ -f "$file" ] || fail "missing ${file#"$root"/}; pass APP_DIR, DOCKERFILE and NGINX_DIR"
done

declared() {
    grep -q "^$1[[:space:]]" "$spec"
}

resolve_images_with_retries() {
    bash "$root/scripts/docker-retry.sh" docker build "$@" --call=outline "$root" >/dev/null
}

build() {
    packages=$(sed -n 's|.*"file:\(/[^"]*\)/[^/"]*".*|\1|p' "$web/package.json" | sort -u)
    set -- -f "$dockerfile" -t "$tag"
    if [ -n "$packages" ]; then
        [ "$(printf '%s\n' "$packages" | wc -l)" -eq 1 ] || fail "file: dependencies point at more than one directory"
        mkdir "$work/packages"
        tar -C "$packages" --exclude=node_modules -cf - . | tar -C "$work/packages" -xf -
        # pnpm accepts the lockfile only when its relative file: paths and package.json's absolute
        # ones name the same directories, so the build mirrors the host paths.
        set -- "$@" --build-context "baukit-typescript=$work/packages" \
            --build-arg "BAUKIT_TYPESCRIPT_PACKAGES=$packages" --build-arg "BAUKIT_WORKSPACE=$root"
    fi
    resolve_images_with_retries "$@"
    docker build "$@" "$root"
}

clerk_key() {
    printf 'pk_test_%s' "$(printf 'clerk.smoke.example.test$' | base64 | tr -d '=\n')"
}

# Writes one --env argument per line for the required values, plus POSTHOG_HOST when declared.
start_env() {
    without=$1
    ! declared POSTHOG_HOST || printf 'BAUKIT_WEB_POSTHOG_HOST=%s\n' "$posthog_host"
    while read -r name kind required _; do
        case $name in '' | '#'*) continue ;; esac
        case $required in required | required-unless:*) ;; *) continue ;; esac
        [ "$name" != "$without" ] || continue
        eval "value=\${BAUKIT_WEB_$name-}"
        if [ -z "$value" ]; then
            case $name:$kind in
                API_URL:*) value=$api_url ;;
                *:url) value="https://$(printf '%s' "$name" | tr 'A-Z_' 'a-z-').smoke.example.test" ;;
                *:clerk-key) value=$(clerk_key) ;;
                WORKOS_CLIENT_ID:*) value=client_smoke ;;
                *) fail "set BAUKIT_WEB_$name for the smoke run" ;;
            esac
        fi
        printf 'BAUKIT_WEB_%s=%s\n' "$name" "$value"
    done <"$spec"
}

# Starts the image the way the chart runs it and prints the container id.
start() {
    start_env "${1:-}" >"$work/env"
    shift $(($# > 0 ? 1 : 0))
    container="baukit-web-smoke-$run_id-$(wc -l <"$work/containers" | tr -d ' ')"
    printf '%s\n' "$container" >>"$work/containers"
    docker run -d --name "$container" --read-only --tmpfs /tmp --tmpfs /var/cache/nginx --user 101 \
        --cap-drop ALL --env-file "$work/env" "$@" -p 127.0.0.1::8080 "$tag" >/dev/null
    printf '%s' "$container"
}

refused() {
    description=$1
    shift
    container=$(start "$@")
    status=$(timeout 60 docker wait "$container") || fail "the start with $description did not stop"
    logs=$(docker logs "$container" 2>&1)
    [ "$status" -ne 0 ] || fail "the start with $description exited 0"
    case $logs in
        *BAUKIT_WEB_API_URL*) ;;
        *) fail "the log for $description does not name BAUKIT_WEB_API_URL: $logs" ;;
    esac
    printf 'image smoke: %s stops the start with exit %s: %s\n' "$description" "$status" \
        "$(printf '%s\n' "$logs" | grep BAUKIT_WEB_API_URL | head -n 1)"
}

header() {
    tr -d '\r' <"$1" | grep -i "^$2: " | head -n 1 | cut -d ' ' -f 2-
}

check_headers() {
    path=$1
    headers=$2
    opener=${3-same-origin}
    policy=$(header "$headers" content-security-policy)
    [ -n "$policy" ] || fail "$path has no Content-Security-Policy"
    case $policy in *@*) fail "$path keeps an unfilled policy slot: $policy" ;; esac
    script_src=$(printf '%s' "$policy" | tr ';' '\n' | sed -n 's/^ *script-src //p')
    [ "$script_src" = "$built_script_src" ] || fail "$path script-src differs from the image's csp-template.txt"
    for hash in $inline_hashes; do
        case " $script_src " in *" $hash "*) ;; *) fail "$path script-src lacks $hash" ;; esac
    done
    printf '%s' "$policy" | tr ';' '\n' | grep -q "^ *connect-src .*$api_origin" ||
        fail "$path connect-src lacks $api_origin"
    printf '%s' "$policy" | tr ';' '\n' | grep -qx " *frame-ancestors 'none'" ||
        fail "$path frame-ancestors is not 'none'"
    [ "$(header "$headers" cross-origin-opener-policy)" = "$opener" ] ||
        fail "$path does not send COOP '$opener'"
    [ "$(header "$headers" cross-origin-resource-policy)" = same-origin ] || fail "$path lacks CORP same-origin"
    [ "$(header "$headers" x-content-type-options)" = nosniff ] || fail "$path lacks nosniff"
    [ "$(header "$headers" referrer-policy)" = no-referrer ] || fail "$path lacks Referrer-Policy no-referrer"
}

# Points $base at $container and waits until it answers.
wait_ready() {
    base="http://$(docker port "$container" 8080/tcp | head -n 1)"
    attempt=0
    until curl -sf "$base/healthz" >/dev/null 2>&1; do
        attempt=$((attempt + 1))
        if [ "$attempt" -ge 100 ] || [ -z "$(docker ps -q --filter "name=^$container\$")" ]; then
            docker logs "$container" >&2
            fail "the image did not answer /healthz"
        fi
        sleep 0.2
    done
}

fetch() {
    curl -sS -o "$work/body" -D "$work/headers" -w '%{http_code}' "$base$1"
}

build
built_script_src=$(docker run --rm --entrypoint cat "$tag" /etc/nginx/baukit-web/csp-template.txt |
    sed -n 's/^script-src //p')
[ -n "$built_script_src" ] || fail "the image has no script-src in csp-template.txt"

container=$(start)
wait_ready
[ "$(fetch /healthz)" = 200 ] || fail "/healthz is not 200"

[ "$(fetch /)" = 200 ] || fail "/ is not 200"
cp "$work/body" "$work/index.html"
cp "$work/headers" "$work/index.headers"
# The hash source of every inline script in the served index.html.
inline_hashes=$(python3 - "$work/index.html" <<'PY'
import base64
import hashlib
import re
import sys

html = open(sys.argv[1], encoding="utf-8").read()
for attributes, body in re.findall(r"<script\b([^>]*)>(.*?)</script>", html, re.S):
    if "src=" not in attributes:
        digest = base64.b64encode(hashlib.sha256(body.encode()).digest()).decode()
        print(f"'sha256-{digest}'")
PY
)
check_headers / "$work/index.headers"
[ "$(header "$work/index.headers" cache-control)" = no-cache ] || fail "/ is not no-cache"

[ "$(fetch /runtime-config.json)" = 200 ] || fail "/runtime-config.json is not 200"
[ "$(header "$work/headers" cache-control)" = no-store ] || fail "/runtime-config.json is not no-store"
smoke_posthog=''
! declared POSTHOG_HOST || smoke_posthog=$posthog_host
python3 - "$work/body" "$api_url" "$smoke_posthog" <<'PY' || fail "/runtime-config.json does not hold the passed values"
import json
import sys

config = json.load(open(sys.argv[1], encoding="utf-8"))
assert config["apiUrl"] == sys.argv[2], config
assert config.get("posthogHost", "") == sys.argv[3], config
assert "mediaOrigin" not in config, config
PY
check_headers /runtime-config.json "$work/headers"

callback="/callback?code=x&state=y"
[ "$(fetch "$callback")" = 200 ] || fail "$callback is not 200"
check_headers "$callback" "$work/headers"

for path in "/suite/authorize?x=1" "/smoke-$$/deep/link"; do
    [ "$(fetch "$path")" = 200 ] || fail "$path is not 200"
    cmp -s "$work/body" "$work/index.html" || fail "$path does not serve index.html"
    [ "$(header "$work/headers" cache-control)" = no-cache ] || fail "$path is not no-cache"
done

asset=$(grep -oE '/(assets|_expo/static)/[^"]*\.js' "$work/index.html" | head -n 1)
[ -n "$asset" ] || fail "index.html references no /assets/*.js or /_expo/static/*.js"
[ "$(fetch "$asset")" = 200 ] || fail "$asset is not 200"
[ "$(header "$work/headers" cache-control)" = "public, max-age=31536000, immutable" ] ||
    fail "$asset is not immutable"
check_headers "$asset" "$work/headers"
[ "$(fetch "${asset%/*}/missing-$$.js")" = 404 ] || fail "a missing asset does not answer 404"
printf 'image smoke: %s inline script hash(es) checked; served %s\n' \
    "$(printf '%s' "$inline_hashes" | grep -c sha256 || true)" \
    "$(header "$work/headers" content-security-policy)"

secret=smoke-report-secret
path_secret=SmokePathSecret42
report() {
    curl -sS -o /dev/null -w '%{http_code}' -H "Content-Type: $1" -H "Referer: $base/pay?code=$secret" \
        --data-binary "$2" "$base/csp-reports"
}

accepted() {
    [ "$(report application/csp-report "$2")" = 204 ] || fail "/csp-reports refuses $1"
}

skimmer=https://skimmer.smoke.example.test
accepted "a report with query strings" "{\"csp-report\":{\"document-uri\":\"https://shop.smoke.example.test/pay?code=$secret\",\"referrer\":\"https://shop.smoke.example.test/?code=$secret\",\"effective-directive\":\"script-src-elem\",\"blocked-uri\":\"$skimmer/plain.js?code=$secret\",\"line-number\":7,\"source-file\":\"https://shop.smoke.example.test/app.js?code=$secret\",\"script-sample\":\"$secret\"}}"
accepted "escaped slashes" "{\"csp-report\":{\"effective-directive\":\"img-src\",\"blocked-uri\":\"https:\\/\\/skimmer.smoke.example.test\\/slashes.png?code=$secret\"}}"
accepted "an escaped quote" "{\"csp-report\":{\"script-sample\":\"\\\"blocked-uri\\\":\\\"$secret\",\"effective-directive\":\"font-src\",\"blocked-uri\":\"$skimmer/quote\\\"$secret\"}}"
accepted "an escaped question mark" "{\"csp-report\":{\"effective-directive\":\"media-src\",\"blocked-uri\":\"$skimmer/unicode\\u003fcode=$secret\"}}"
accepted "a report with codes in paths" "{\"csp-report\":{\"document-uri\":\"https://shop.smoke.example.test/invite/$path_secret\",\"effective-directive\":\"frame-src\",\"blocked-uri\":\"https:\\/\\/skimmer.smoke.example.test\\/$path_secret\",\"source-file\":\"https://shop.smoke.example.test/assets/index-B1a2.js\"}}"
accepted "a report without a blocked address" "{\"csp-report\":{\"document-uri\":\"https://shop.smoke.example.test/invite%2F$path_secret\",\"effective-directive\":\"style-src-attr\",\"blocked-uri\":\"inline\",\"source-file\":\"https://user:$path_secret@shop.smoke.example.test/\"}}"
[ "$(report application/reports+json "[]")" = 415 ] || fail "/csp-reports accepts application/reports+json"
[ "$(fetch /csp-reports)" = 403 ] || fail "/csp-reports answers GET"
head -c 20000 /dev/zero | tr '\0' a >"$work/large"
[ "$(report application/csp-report "@$work/large")" = 413 ] || fail "/csp-reports accepts 20 kB"
limited=0
for _ in $(seq 60); do
    [ "$(report application/csp-report '{}')" != 429 ] || limited=$((limited + 1))
done
[ "$limited" -gt 0 ] || fail "/csp-reports does not rate limit 60 reports in a row"
head -c 2000000 /dev/zero >"$work/upload"
for path in / /smoke-callback /assets/missing.js; do
    curl -sS -o /dev/null -H "Referer: $base/?code=$secret" "$base$path?code=$secret"
done
visit() {
    curl -sS -o /dev/null --path-as-is -H "Referer: $base/invite/$path_secret" "$@" || true
}
for path in "/invite/$path_secret" "/invite/$path_secret/logo.png" "/invite%2F$path_secret" "//invite/$path_secret" \
    "/$path_secret" "/assets/../invite/$path_secret" "/assets/%2e%2e/invite/$path_secret"; do
    visit "$base$path?token=$secret"
done
visit --request-target "/invite/$path_secret HTTP/1.1 x" "$base/"
visit --data-binary "@$work/upload" "$base/invite/$path_secret"
docker logs "$container" >"$work/log" 2>&1
grep -q '"GET /smoke-callback HTTP' "$work/log" || fail "the container log lacks the page request"
grep -q '"GET /invite/\* HTTP/1.1" 200 ' "$work/log" || fail "the container log lacks the first path segment or the status of a page"
grep -qF "\"GET ${asset%/*}/missing-$$.js HTTP/1.1\" 404 " "$work/log" || fail "the container log lacks the name of a missing asset"
! grep -n -e "$secret" -e "$path_secret" "$work/log" || fail "the container log holds a secret from a URL"
python3 - "$work/log" "$skimmer" <<'PY' || fail "the container log lacks the violation reports as JSON lines"
import json
import sys

lines = open(sys.argv[1], encoding="utf-8").read().splitlines()
reports = [json.loads(line) for line in lines if '"csp_violation_report"' in line]
blocked = {r["effective_directive"]: r["blocked_uri"].replace("\\/", "/") for r in reports}
expected = {
    "script-src-elem": "/plain.js",
    "img-src": "/slashes.png",
    "font-src": "/quote",
    "media-src": "/unicode",
}
for directive, path in expected.items():
    assert blocked.get(directive) == sys.argv[2] + path, reports
first = next(r for r in reports if r["effective_directive"] == "script-src-elem")
assert first["document_uri"] == "https://shop.smoke.example.test/pay", first
assert first["source_file"] == "https://shop.smoke.example.test/app.js", first
assert first["line_number"] == "7", first
codes = next(r for r in reports if r["effective_directive"] == "frame-src")
assert codes["document_uri"] == "https://shop.smoke.example.test/invite", codes
assert codes["blocked_uri"].replace("\\/", "/") == sys.argv[2], codes
assert codes["source_file"] == "https://shop.smoke.example.test/assets", codes
inline = next(r for r in reports if r["effective_directive"] == "style-src-attr")
assert (inline["document_uri"], inline["blocked_uri"], inline["source_file"]) == (
    "https://shop.smoke.example.test/invite",
    "inline",
    "",
), inline
PY

if declared POPUP_SIGN_IN; then
    container=$(start '' --env BAUKIT_WEB_POPUP_SIGN_IN=true)
    wait_ready
    for path in / "/callback?state=y" "/search?mystate=y&barcode=x" "$asset"; do
        [ "$(fetch "$path")" = 200 ] || fail "$path is not 200 with popup sign-in"
        check_headers "$path" "$work/headers" same-origin-allow-popups
    done
    for path in "$callback" "/?state=y&iss=z&error=access_denied" /sign-in-popup.html; do
        [ "$(fetch "$path")" = 200 ] || fail "$path is not 200 with popup sign-in"
        check_headers "$path" "$work/headers" ''
    done
fi

refused "BAUKIT_WEB_API_URL unset" API_URL
refused "BAUKIT_WEB_API_URL='https://x;y'" API_URL --env 'BAUKIT_WEB_API_URL=https://x;y'
printf 'image smoke: passed\n'
