#!/usr/bin/env bash
set -euo pipefail

# Runs the browser sign-in of @baukit/auth-web against a real Keycloak that confirms e-mail addresses:
# the mail link opens a new tab, and a signed-in person creates another account. Needs Docker, the
# built packages and Playwright's Chromium. KEYCLOAK_IMAGE names another image, and
# SECOND_TAB_BROWSER=webkit another browser.
repo_root=$(cd "$(dirname "$0")/.." && pwd)
cd "$repo_root"
# shellcheck source=scripts/own-session.sh
. scripts/own-session.sh
keycloak_image=${KEYCLOAK_IMAGE:-quay.io/keycloak/keycloak:26.8.4@sha256:d6fa62cdbf02f731d58ecc23d26dc90d3696a7bd839d6452189ad19b454bb165}
mailbox_image=axllent/mailpit:v1.35.1@sha256:1f1a10999bb1ff72519f4d2693b1e08d878dd90f3beeb6abb5ecf1889f960721
name=baukit-second-tab-$$-$(od -An -N4 -tx1 /dev/urandom | tr -d '[:space:]')
readonly READY_ATTEMPTS=120

cleanup() {
    trap '' HUP INT TERM
    in_own_session docker rm --force --volumes "$name-keycloak" "$name-mailbox" >/dev/null 2>&1 || true
    in_own_session docker network rm "$name" >/dev/null 2>&1 || true
    trap - EXIT
    exit "$1"
}
trap 'cleanup "$?"' EXIT
trap 'cleanup 129' HUP
trap 'cleanup 130' INT
trap 'cleanup 143' TERM

docker network create "$name" >/dev/null
bash scripts/docker-retry.sh docker run --detach --name "$name-mailbox" --network "$name" --network-alias mailbox \
    --memory 128m --publish 127.0.0.1::8025 "$mailbox_image" >/dev/null
bash scripts/docker-retry.sh docker run --detach --name "$name-keycloak" --network "$name" --cpus 2 --memory 1g \
    --publish 127.0.0.1::8080 \
    --volume "$repo_root/templates/backend/__auth__/keycloak/themes:/opt/keycloak/themes:ro" \
    --env KC_BOOTSTRAP_ADMIN_USERNAME=admin --env KC_BOOTSTRAP_ADMIN_PASSWORD=admin \
    --env JAVA_OPTS_KC_HEAP='-Xms128m -Xmx512m' \
    --env JAVA_OPTS_APPEND=-XX:ActiveProcessorCount=2 \
    "$keycloak_image" start-dev >/dev/null

host_port() {
    docker port "$1" "$2/tcp" | sed -n '1s/.*://p'
}
keycloak_port=$(host_port "$name-keycloak" 8080)
mailbox_port=$(host_port "$name-mailbox" 8025)

is_ready() {
    curl --fail --silent --output /dev/null "$1"
}
attempt=0
until is_ready "http://127.0.0.1:$keycloak_port/realms/master/.well-known/openid-configuration" &&
    is_ready "http://127.0.0.1:$mailbox_port/readyz"; do
    attempt=$((attempt + 1))
    if [[ $attempt -ge $READY_ATTEMPTS ]]; then
        docker logs --tail 50 "$name-keycloak" >&2
        echo "keycloak-second-tab.sh: Keycloak or the mailbox did not become ready" >&2
        exit 1
    fi
    sleep 1
done

BAUKIT_KEYCLOAK_URL="http://127.0.0.1:$keycloak_port" \
BAUKIT_MAILBOX_URL="http://127.0.0.1:$mailbox_port" \
    python3 scripts/loopback_relay.py --port "$keycloak_port" --port "$mailbox_port" -- \
    node typescript/packages/auth-node/scripts/keycloak-second-tab.mjs
