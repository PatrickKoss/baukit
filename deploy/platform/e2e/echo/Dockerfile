# Tiny app for the baukit-app chart in the e2e cluster. It answers the chart's
# probes on the ops port and a fixed body on the http port.
ARG NGINX_IMAGE=nginx/nginx-unprivileged:1.31.10-alpine@sha256:2f67b750ab262c5821e067286dd0dc1adaee0ee8418fbe4956e751ac614b668a
FROM ${NGINX_IMAGE}
USER root
RUN apk upgrade --no-cache libssl3 libcrypto3 busybox busybox-binsh ssl_client
# faulty.conf and fading.conf build the images the canary e2e rolls back.
ARG ECHO_CONF=default.conf
COPY ${ECHO_CONF} /etc/nginx/conf.d/default.conf
COPY requests.js traced.js /etc/nginx/njs/
RUN sed -i '1i load_module modules/ngx_http_js_module.so;' /etc/nginx/nginx.conf
USER 101
