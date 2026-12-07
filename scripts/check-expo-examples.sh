#!/usr/bin/env sh
# Type-checks, lints and bundles the Expo apps under examples/. They install the built TypeScript packages.
set -eu

cd "$(dirname "$0")/.."
for example in examples/expo-*; do
  CI=1 corepack pnpm --dir "$example" install --frozen-lockfile
  corepack pnpm --dir "$example" run typecheck
  corepack pnpm --dir "$example" run lint
  CI=1 EXPO_OFFLINE=1 corepack pnpm --dir "$example" exec expo export --platform android --output-dir artifacts/bundle
done
