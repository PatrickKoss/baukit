# Run `corepack pnpm build` first. The Helm chart's `web` component supplies
# the nginx config that sends dist/csp.txt as the Content-Security-Policy, next
# to COOP and CORP `same-origin`.
FROM nginx/nginx-unprivileged:1.31.10-alpine@sha256:2f67b750ab262c5821e067286dd0dc1adaee0ee8418fbe4956e751ac614b668a
USER root
RUN apk upgrade --no-cache libssl3 libcrypto3 busybox busybox-binsh ssl_client
COPY dist/ /usr/share/nginx/html/
USER 101
