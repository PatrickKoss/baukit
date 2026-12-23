#!/bin/sh
# Serves a built web client with `vite preview` and checks its security headers and runtime config.
# vite runs without the pnpm wrapper, which does not forward signals, so the EXIT trap stops it.
set -eu

web=${1:?usage: check-web-headers.sh WEB_DIR}
port=${WEB_HEADERS_PORT:-4173}
headers=$(mktemp)
log=$(mktemp)
stop() {
    if [ -n "${!:-}" ]; then
        kill "$!" 2>/dev/null || true
        wait "$!" 2>/dev/null || true
    fi
}
# dash drops a signal that reaches a new child before it reset its traps, so a stop removes the headers
# file first and the child looks for it, see
# https://git.kernel.org/pub/scm/utils/dash/dash.git/tree/src/trap.c?h=v0.5.12#n94
clean_up() {
    trap '' HUP INT TERM
    rm -f "$headers"
    stop
    rm -f "$log"
}
clean_up_and_exit() {
    clean_up
    trap - EXIT
    exit "$1"
}
trap clean_up EXIT
trap 'clean_up_and_exit 129' HUP
trap 'clean_up_and_exit 130' INT
trap 'clean_up_and_exit 143' TERM

# Usage: serve ENV_ARGUMENT..., which env(1) applies to vite.
serve() {
    stop
    (
        [ -e "$headers" ] || exit 143
        cd "$web"
        exec env "$@" node node_modules/vite/bin/vite.js preview --port "$port" --strictPort
    ) >"$log" 2>&1 &
    attempt=0
    until curl -sfI "http://localhost:$port/" >"$headers"; do
        attempt=$((attempt + 1))
        if [ "$attempt" -ge 100 ] || ! kill -0 "$!" 2>/dev/null; then
            cat "$log" >&2
            echo "vite preview did not serve $web" >&2
            exit 1
        fi
        sleep 0.2
    done
}

serve -u BAUKIT_WEB_POPUP_SIGN_IN
policy=$(tr -d '\r' <"$headers" | sed -n 's/^[Cc]ontent-[Ss]ecurity-[Pp]olicy: //p')
fail() {
    cat "$headers" >&2
    echo "$1" >&2
    exit 1
}
[ -n "$policy" ] || fail "no Content-Security-Policy header"
case $policy in
    *@*) fail "served policy keeps an unfilled runtime slot" ;;
esac
script_src=$(printf '%s' "$policy" | tr ';' '\n' | sed -n 's/^ *script-src //p')
built_script_src=$(sed -n 's/^script-src //p' "$web/dist/csp-template.txt")
[ "$script_src" = "$built_script_src" ] || fail "served script-src differs from dist/csp-template.txt"
printf '%s' "$policy" | tr ';' '\n' | grep -qx " *frame-ancestors 'none'" || fail "frame-ancestors is not 'none'"
case " $script_src " in
    *" 'self' "*) ;;
    *) fail "script-src lacks 'self'" ;;
esac
case "$script_src" in
    *unsafe-inline* | *unsafe-eval*) fail "script-src allows unsafe sources" ;;
esac
tr -d '\r' <"$headers" | grep -qi '^x-content-type-options: nosniff$' || fail "no X-Content-Type-Options: nosniff"
tr -d '\r' <"$headers" | grep -qi '^cross-origin-opener-policy: same-origin$' || fail "no Cross-Origin-Opener-Policy: same-origin"
tr -d '\r' <"$headers" | grep -qi '^cross-origin-resource-policy: same-origin$' || fail "no Cross-Origin-Resource-Policy: same-origin"
tr -d '\r' <"$headers" | grep -qi '^referrer-policy: no-referrer$' || fail "no Referrer-Policy: no-referrer"
! tr -d '\r' <"$headers" | grep -qi '^cross-origin-embedder-policy:' || fail "Cross-Origin-Embedder-Policy must stay unset"
config=$(curl -sfD "$headers" "http://localhost:$port/runtime-config.json") || fail "vite preview does not serve /runtime-config.json"
tr -d '\r' <"$headers" | grep -qi '^cache-control: no-store$' || fail "/runtime-config.json is cacheable"
case $config in
    *'"apiUrl":"http'*) ;;
    *) fail "/runtime-config.json has no apiUrl: $config" ;;
esac

callback="http://localhost:$port/callback?code=x&state=y"
curl -sfD "$headers" -o /dev/null "$callback" || fail "vite preview does not serve the sign-in callback"
tr -d '\r' <"$headers" | grep -qi '^cross-origin-opener-policy: same-origin$' || fail "the sign-in callback lacks COOP same-origin"
serve BAUKIT_WEB_POPUP_SIGN_IN=true
tr -d '\r' <"$headers" | grep -qi '^cross-origin-opener-policy: same-origin-allow-popups$' || fail "popup sign-in does not send COOP same-origin-allow-popups"
curl -sfD "$headers" -o /dev/null "$callback" || fail "vite preview does not serve the sign-in callback"
! grep -qi '^cross-origin-opener-policy:' "$headers" || fail "the sign-in callback sends COOP with popup sign-in"
echo "web headers: $policy"
