.PHONY: toolchain fmt lint test check ci platform-validate policies policies-test platform-e2e platform-e2e-nodes observe-forward platform-up platform-down platform-nuke platform-recreate platform-status ts-install ts-build ts-fmt ts-lint ts-test ts-browser-deps ts-browser-test ts-check cli-fmt cli-lint cli-test cli-check cli-ci scripts-test example-lockfiles-check examples-test mcp-fixture-gate affected-fixture-gate ci-gate generated-fixture-gate platform-fixture-gate install-skills android-sdk-setup native-android-gate apk-bundle-gate expo-device-conformance expo-device-conformance-prepare media-grants-test media-grants-njs-test load-smoke sbom

RUST_MANIFEST := rust/Cargo.toml
TS_DIR := typescript
CLI_MANIFEST := cli/Cargo.toml
MEDIA_GRANTS_NJS := deploy/media-grants/njs
NJS_IMAGE := nginx:1.31.8-alpine@sha256:fed7e14be83cbd2661a75cdc5b872d936cf155d46c327084d30b8df19ae88d72

toolchain:
	@command -v mise >/dev/null || (echo "missing: mise (https://mise.jdx.dev/getting-started.html)" && exit 1)
	mise install
	mise exec -- corepack enable

fmt: ts-fmt
	cargo fmt --manifest-path $(RUST_MANIFEST) --all --check

lint: ts-lint
	sh scripts/ci-gate.sh --step rust-clippy

test: ts-test
	cargo test --manifest-path $(RUST_MANIFEST)

check: ts-check
	cargo check --manifest-path $(RUST_MANIFEST) --workspace --all-targets

ci: example-lockfiles-check fmt lint test examples-test check suite-features-check package-dependencies-check ts-check ts-browser-test cli-ci scripts-test platform-validate media-grants-test media-grants-njs-test verify

.PHONY: suite-features-check package-dependencies-check
suite-features-check:
	./scripts/check-suite-features.sh

package-dependencies-check:
	python3 scripts/check-package-dependencies.py

media-grants-test:
	node --test $(MEDIA_GRANTS_NJS)/media-grant.test.mjs

media-grants-njs-test:
	docker image inspect $(NJS_IMAGE) >/dev/null 2>&1 || bash scripts/docker-retry.sh docker pull --quiet $(NJS_IMAGE)
	for engine in njs QuickJS; do \
		docker run --rm -v "$(CURDIR):/repo:ro" $(NJS_IMAGE) njs -n $$engine -m -p /repo/$(MEDIA_GRANTS_NJS) /repo/$(MEDIA_GRANTS_NJS)/run-njs-vectors.js /repo/fixtures/media-grants/vectors-v1.json || exit 1; \
	done

platform-validate:
	./deploy/platform/validate.sh

platform-e2e:
	./deploy/platform/e2e/run.sh

platform-e2e-nodes:
	./deploy/platform/e2e/run.sh --three-nodes

observe-forward:
	./deploy/platform/observe-forward.sh

policies:
	sh scripts/kyverno-policies.sh all

policies-test:
	sh scripts/kyverno-policies.sh test

# Opt-in, not part of ci: needs a running generated API, see deploy/smoke/README.md.
load-smoke:
	./deploy/smoke/run-load-smoke.sh

platform-up platform-down platform-nuke platform-recreate platform-status:
	./deploy/platform/platform-lifecycle.sh $(if $(PLATFORM_CONFIG),--config "$(PLATFORM_CONFIG)") $(patsubst platform-%,%,$@)

cli-fmt:
	cargo fmt --manifest-path $(CLI_MANIFEST) --all --check

cli-lint:
	cargo clippy --manifest-path $(CLI_MANIFEST) --all-targets -- -D warnings

cli-test:
	cargo test --manifest-path $(CLI_MANIFEST)

cli-check:
	cargo check --manifest-path $(CLI_MANIFEST) --all-targets

cli-ci: cli-fmt cli-lint cli-test cli-check

sbom:
	scripts/install-deploy-tools.sh --only trivy
	scripts/sbom.sh

scripts-test:
	scripts/install-deploy-tools.sh --only pyyaml
	. deploy/lib/tools.sh && baukit_use_tools "$(CURDIR)" pyyaml && python3 -m unittest discover -s scripts -p 'test_*.py'

example-lockfiles-check:
	python3 scripts/check-example-lockfiles.py

examples-test:
	cargo test --locked --manifest-path examples/minimal-api/Cargo.toml

# backend, web, mobile, mobile-pwa, mobile-pwa-auth, mobile-pwa-clerk, mobile-pwa-workos, combined, mcp, auth, clerk, workos, platform-standalone, platform
# Override with FIXTURE_FLAVORS="backend platform" for a targeted check.
generated-fixture-gate:
	./scripts/generated-fixture-gate.sh $(FIXTURE_FLAVORS)

platform-fixture-gate:
	./scripts/generated-fixture-gate.sh platform-standalone platform

affected-fixture-gate:
	./scripts/affected-fixture-gate.sh

ci-gate:
	sh scripts/ci-gate.sh

mcp-fixture-gate:
	./scripts/generated-fixture-gate.sh auth

install-skills:
	@test -n "$(TARGET)" || (echo "TARGET is required: make install-skills TARGET=<product-dir>" >&2; exit 2)
	./agent-skills/install.sh --target "$(TARGET)"

android-sdk-setup:
	./scripts/android-sdk-setup.sh

ifeq ($(origin ANDROID_ENGINE),command line)
export BAUKIT_QA_ANDROID_ENGINE := $(ANDROID_ENGINE)
endif
ASK_ANDROID_ENGINE := ANDROID_HOME="$${ANDROID_HOME:-$$HOME/Android/Sdk}" bash templates/mobile/mobile/scripts/qa/android.sh

.PHONY: android-engine
android-engine:
	@$(ASK_ANDROID_ENGINE) version scripts/ci-gate.toml

NATIVE_EMULATOR_PORT ?= $(shell python3 -c 'import tomllib; print(tomllib.load(open("scripts/ci-gate.toml", "rb"))["quality"]["android_emulator_port"])')
NATIVE_EMULATORS ?= $(shell python3 -c 'import tomllib; print(tomllib.load(open("scripts/ci-gate.toml", "rb"))["quality"]["android_emulators"])')
PLAYWRIGHT_BROWSERS_PATH ?= $(or $(XDG_CACHE_HOME),$(HOME)/.cache)/ms-playwright

# EXPO_OFFLINE: Expo API "expected" versions move with upstream releases; the release-age cooldown blocks following them.
native-android-gate: android-engine android-sdk-setup
	@set -e; \
	android_engine="$$($(ASK_ANDROID_ENGINE) engine scripts/ci-gate.toml)"; \
	fixture_parent="$${NATIVE_FIXTURE_PARENT:-$(CURDIR)/.generated-fixture/native-android}"; \
	if [ -z "$${NATIVE_FIXTURE_PARENT:-}" ]; then rm -rf "$(CURDIR)/.generated-fixture/native-android"; fi; \
	mkdir -p "$$fixture_parent"; \
	if [ "$${BAUKIT_TYPESCRIPT_BUILT:-0}" != 1 ]; then \
		corepack pnpm@12.30.1 --dir $(TS_DIR) install --frozen-lockfile --ignore-scripts; \
		./scripts/build-fixture-ts-packages.sh; \
	fi; \
	cargo build --manifest-path $(CLI_MANIFEST) --bin baukit; \
	cli/target/debug/baukit new fixture --mobile $(NATIVE_FLAGS) --dir "$$fixture_parent" --baukit-path rust; \
	corepack pnpm@12.30.1 --dir "$$fixture_parent/fixture/mobile" install --frozen-lockfile; \
	EXPO_OFFLINE=1 corepack pnpm@12.30.1 --dir "$$fixture_parent/fixture/mobile" exec expo install --check; \
	ANDROID_HOME="$${ANDROID_HOME:-$$HOME/Android/Sdk}" ANDROID_SDK_ROOT="$${ANDROID_SDK_ROOT:-$${ANDROID_HOME:-$$HOME/Android/Sdk}}" \
		BAUKIT_QA_APK_VARIANT=debug BAUKIT_QA_GRADLE_ARGS="--stacktrace --warning-mode all" \
		BAUKIT_QA_GRADLE_LOG="$$fixture_parent/assemble.log" \
		bash "$$fixture_parent/fixture/mobile/scripts/qa/build-android.sh"; \
	python3 scripts/check-gradle-deprecations.py --project "$$fixture_parent/fixture/mobile" "$$fixture_parent/assemble.log"; \
	cp "$$fixture_parent/fixture/mobile/.maestro/smoke.yaml" "$$fixture_parent/fixture/mobile/.maestro/smoke-second-shard.yaml"; \
	ANDROID_HOME="$${ANDROID_HOME:-$$HOME/Android/Sdk}" ANDROID_SDK_ROOT="$${ANDROID_SDK_ROOT:-$${ANDROID_HOME:-$$HOME/Android/Sdk}}" \
		BAUKIT_QA_ANDROID_ENGINE="$$android_engine" BAUKIT_QA_SKIP_BUILD=1 BAUKIT_QA_ANDROID_AVD=baukit-native-qa BAUKIT_QA_ANDROID_PORT=$(NATIVE_EMULATOR_PORT) BAUKIT_QA_ANDROID_EMULATORS=$(NATIVE_EMULATORS) BAUKIT_QA_HEADLESS=1 \
		make --no-print-directory -C "$$fixture_parent/fixture/mobile" qa-android-setup e2e-android
	@$(ASK_ANDROID_ENGINE) version scripts/ci-gate.toml

apk-bundle-gate: android-sdk-setup
	@set -e; \
	rm -rf "$(CURDIR)/.generated-fixture/apk-bundle"; \
	mkdir -p "$(CURDIR)/.generated-fixture/apk-bundle"; \
	if [ "$${BAUKIT_TYPESCRIPT_BUILT:-0}" != 1 ]; then \
		corepack pnpm@12.30.1 --dir $(TS_DIR) install --frozen-lockfile --ignore-scripts; \
		./scripts/build-fixture-ts-packages.sh; \
	fi; \
	cargo build --manifest-path $(CLI_MANIFEST) --bin baukit; \
	cli/target/debug/baukit new fixture --mobile --dir .generated-fixture/apk-bundle --baukit-path rust; \
	corepack pnpm@12.30.1 --dir .generated-fixture/apk-bundle/fixture/mobile install --frozen-lockfile; \
	ANDROID_HOME="$${ANDROID_HOME:-$$HOME/Android/Sdk}" ANDROID_SDK_ROOT="$${ANDROID_SDK_ROOT:-$${ANDROID_HOME:-$$HOME/Android/Sdk}}" \
		BAUKIT_ANDROID_ARCH=x86_64 python3 scripts/check-apk-bundle.py .generated-fixture/apk-bundle/fixture/mobile

expo-device-conformance:
	./examples/expo-device-conformance/scripts/run-android.sh

expo-device-conformance-prepare:
	BAUKIT_ANDROID_PHASE=prepare ./examples/expo-device-conformance/scripts/run-android.sh

ts-install:
	corepack pnpm --dir $(TS_DIR) install --frozen-lockfile

ts-build: ts-install
	corepack pnpm --dir $(TS_DIR) run build

ts-fmt: ts-install
	corepack pnpm --dir $(TS_DIR) run format:check

ts-lint: ts-install
	corepack pnpm --dir $(TS_DIR) run lint

ts-test: ts-install
	corepack pnpm --dir $(TS_DIR) run test:source-maps
	corepack pnpm --dir $(TS_DIR) run test

ts-browser-deps: ts-install
	PLAYWRIGHT_BROWSERS_PATH="$(PLAYWRIGHT_BROWSERS_PATH)" corepack pnpm --dir $(TS_DIR) --filter @baukit/data-contracts-dexie exec playwright install --with-deps chromium webkit

ts-browser-test: ts-install
	PLAYWRIGHT_BROWSERS_PATH="$(PLAYWRIGHT_BROWSERS_PATH)" corepack pnpm --dir $(TS_DIR) --filter @baukit/data-contracts-dexie exec playwright install chromium webkit
	PLAYWRIGHT_BROWSERS_PATH="$(PLAYWRIGHT_BROWSERS_PATH)" scripts/ts-browser.sh data-contracts-dexie navigation csp pwa-web

ts-check: ts-install
	corepack pnpm --dir $(TS_DIR) run check
	scripts/check-expo-examples.sh
	node $(TS_DIR)/packages/eslint-config/baukit-format.js $(TS_DIR) deploy examples
	node $(TS_DIR)/packages/eslint-config/lint-audit.js $(TS_DIR) deploy examples

# Verification lanes. Each target runs one ci-gate step, the same command CI runs.
.PHONY: contract-fuzz skill-evals skill-tasks ui-explore kani kani-full verus proof-mutants mutants mutants-diff ts-mutants ts-mutants-diff models model-traces sim-long fuzz fuzz-long migrations-check workflows-audit vectors vectors-check proofs-list verify
FUZZ_SECONDS ?= 900

kani:
	sh scripts/ci-gate.sh --step kani

kani-full:
	sh scripts/ci-gate.sh --step kani-full

verus:
	sh scripts/ci-gate.sh --step verus

proof-mutants:
	sh scripts/ci-gate.sh --step proof-mutants-full

# Full mutation runs lease a docker-heavy slot when BAUKIT_HEAVY_SLOT_DIR is set.
GATE_LEASE = PYTHONPATH=templates/common/scripts python3 templates/common/__strict__/scripts/gate_locks.py lease docker-heavy --

mutants:
	$(GATE_LEASE) sh scripts/ci-gate.sh --step mutants-full

mutants-diff:
	$(GATE_LEASE) python3 scripts/mutants.py rust-diff --no-budget

ts-mutants:
	$(GATE_LEASE) sh scripts/ci-gate.sh --step ts-mutants-full

ts-mutants-diff:
	python3 scripts/mutants.py ts-diff --no-budget

models:
	sh scripts/ci-gate.sh --step models

model-traces:
	sh scripts/ci-gate.sh --step model-traces

sim-long:
	sh scripts/ci-gate.sh --step sim-long

fuzz:
	sh scripts/ci-gate.sh --step fuzz

contract-fuzz:
	sh scripts/ci-gate.sh --step contract-fuzz

skill-evals:
	sh scripts/ci-gate.sh --step skill-evals

skill-tasks:
	sh scripts/ci-gate.sh --step skill-tasks

ui-explore:
	sh scripts/ci-gate.sh --step ui-explore

fuzz-long:
	BAUKIT_FUZZ_SECONDS=$(FUZZ_SECONDS) sh scripts/ci-gate.sh --step fuzz-nightly

migrations-check:
	sh scripts/ci-gate.sh --step migrations

workflows-audit:
	sh scripts/ci-gate.sh --step workflows

vectors:
	sh scripts/ci-gate.sh --step vectors-regenerate

vectors-check:
	sh scripts/ci-gate.sh --step vectors

proofs-list:
	@python3 scripts/list-proofs.py

verify: kani models vectors-check migrations-check workflows-audit
