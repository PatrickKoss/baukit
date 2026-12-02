#!/bin/sh
# Writes the runtime config nginx serves from BAUKIT_WEB_API_URL and stops the container without it.
# nginx serves /tmp/baukit-web; TMPDIR is unset in the container and only tests set it.
set -eu
api_url=${BAUKIT_WEB_API_URL:-}
case $api_url in
  http://* | https://*) ;;
  *)
    echo "BAUKIT_WEB_API_URL must be an http(s) URL, got '$api_url'" >&2
    exit 1
    ;;
esac
case $api_url in
  *[\\\"\ ]*)
    echo "BAUKIT_WEB_API_URL must not contain quotes, backslashes or spaces" >&2
    exit 1
    ;;
esac
runtime_dir=${TMPDIR:-/tmp}/baukit-web
mkdir -p "$runtime_dir"
printf '{"apiUrl":"%s"}\n' "$api_url" >"$runtime_dir/runtime-config.json"
