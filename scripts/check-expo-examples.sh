#!/usr/bin/env sh
# Type-checks and lints the Expo apps under examples/. They install the built TypeScript packages.
set -eu

cd "$(dirname "$0")/.."
for example in examples/expo-*; do
  CI=1 corepack pnpm --dir "$example" install --frozen-lockfile
  corepack pnpm --dir "$example" run typecheck
  corepack pnpm --dir "$example" run lint
done
