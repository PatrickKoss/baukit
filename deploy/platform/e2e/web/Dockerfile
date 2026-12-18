# Stand-in for a product web image in the e2e cluster. Like the image a product builds from
# web/Dockerfile, it runs on a read-only root, writes only under /tmp and reads BAUKIT_WEB_* at start.
ARG NGINX_IMAGE=nginx/nginx-unprivileged:1.31.11-alpine@sha256:49e1d0154e09907c0042c8ac6c48b760c3f1a36d0859bbe29be7738134d794b8
FROM ${NGINX_IMAGE}
USER root
RUN apk upgrade --no-cache libssl3 libcrypto3 busybox busybox-binsh ssl_client
COPY default.conf /etc/nginx/conf.d/default.conf
COPY --chmod=0755 40-runtime-config.sh /docker-entrypoint.d/40-runtime-config.sh
USER 101
