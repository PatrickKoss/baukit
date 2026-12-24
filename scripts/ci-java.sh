#!/usr/bin/env bash
set -euo pipefail

[[ "${GITHUB_ACTIONS:-}" == "true" ]] || { echo "ci-java.sh only runs on GitHub-hosted runners" >&2; exit 2; }
[[ "$(uname -sm)" == "Linux x86_64" ]] || { echo "ci-java.sh only knows the Linux x86_64 build" >&2; exit 2; }

build="25.0.4.1+1"
sha256="dbb698396d478e7fa2b1e50f4103324b2a99b90569ee27c33f2261f9215cf41e"
url="https://github.com/adoptium/temurin25-binaries/releases/download/jdk-${build/+/%2B}/OpenJDK25U-jdk_x64_linux_hotspot_${build/+/_}.tar.gz"

archive="${RUNNER_TEMP:?}/temurin.tar.gz"
java_home="$RUNNER_TEMP/temurin-$build"
curl --fail --silent --show-error --location --retry 5 --retry-all-errors --output "$archive" "$url"
echo "$sha256  $archive" | sha256sum --check --strict -

mkdir -p "$java_home"
tar --extract --gzip --file "$archive" --directory "$java_home" --strip-components 1
rm -f "$archive"
grep -Fqx "JAVA_RUNTIME_VERSION=\"$build-LTS\"" "$java_home/release"
echo "JAVA_HOME=$java_home" >> "${GITHUB_ENV:?}"
echo "$java_home/bin" >> "${GITHUB_PATH:?}"
