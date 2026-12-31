FROM ghcr.io/aglose/apksim:0.110.0@sha256:3b92eacab2dbd4b9d294a0a6756246b9cb4fc6ac6c8d68b1452de031f29d7799
ARG MAESTRO_VERSION
ARG MAESTRO_SHA256
RUN set -eu; \
    [ "$(uname -m)" = x86_64 ] || { echo "the files below are for x86_64" >&2; exit 1; }; \
    mkdir -p /tmp/tools /opt/maestro /usr/local/lib/python3.12/dist-packages; \
    cd /tmp/tools; \
    fetch() { wget --quiet --tries=3 --output-document="$1" "$3"; echo "$2  $1" | sha256sum --check --strict -; }; \
    fetch grpcio.zip 9c0c24336610a4a02607336b73ddd12d8751cbff6fb1d6e3ba937ef30a3bffb5 \
      https://files.pythonhosted.org/packages/58/8e/c1f39eac3738ac4af0a1de015f29cbd2f2de6deeceea26773e3fe3c05060/grpcio-1.86.1-cp312-cp312-manylinux2014_x86_64.manylinux_2_17_x86_64.whl; \
    fetch typing-extensions.zip 481caa481374e813c1b176ada14e97f1f67a4539ce9cfeb3f350d78d6370c2e8 \
      https://files.pythonhosted.org/packages/49/d3/b8441a820a491ddfc024b0b0cf0393375b75ea13866d9c66727e54c2fc80/typing_extensions-4.16.0-py3-none-any.whl; \
    fetch platform-tools.zip 214548146cadb2ca3508143d8a1d4be4c59de5bb837253e3ede89ed74cf450d1 \
      https://dl.google.com/android/repository/platform-tools_r37.0.3-linux.zip; \
    fetch maestro.zip "$MAESTRO_SHA256" \
      "https://github.com/mobile-dev-inc/Maestro/releases/download/cli-$MAESTRO_VERSION/maestro.zip"; \
    for wheel in grpcio typing-extensions; do \
      python3 -m zipfile --extract "$wheel.zip" /usr/local/lib/python3.12/dist-packages; \
    done; \
    python3 -m zipfile --extract platform-tools.zip /opt; \
    python3 -m zipfile --extract maestro.zip /opt; \
    chmod -R a+rX /opt/maestro /opt/platform-tools /usr/local/lib/python3.12/dist-packages; \
    chmod 0755 /opt/platform-tools/adb /opt/maestro/bin/maestro; \
    /opt/platform-tools/adb version; \
    python3 -c 'import grpc.aio; print("grpcio", grpc.__version__)'; \
    test -f /opt/maestro/lib/maestro-client.jar; \
    cd /; \
    rm -rf /tmp/tools
ENV PATH="/opt/maestro/bin:/opt/platform-tools:${PATH}" \
    HOME=/tmp \
    MAESTRO_CLI_NO_ANALYTICS=1 \
    MAESTRO_CLI_ANALYSIS_NOTIFICATION_DISABLED=true \
    MAESTRO_OPTS="-Xmx768m -XX:ActiveProcessorCount=2 -Duser.home=/tmp"
USER 65534:65534
