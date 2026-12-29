.PHONY: setup preflight fmt lint test test-scripts check{% if context.quality_strict %} ci{% endif %}{% if context.web %} check-web{% endif %}{% if context.mobile %} check-mobile qa-setup qa-android-setup qa-ios-setup qa-android-build qa-ios-build qa-android-engine qa-android qa-ios e2e-mobile e2e-mobile-live e2e-android e2e-android-live e2e-ios e2e-ios-live qa-android-down qa-ios-down qa-down{% endif %} lockfiles sim sim-long mutants mutants-diff{% if context.web or context.mobile %} ts-mutants{% endif %} models-inductive contract-breaking run{% if context.worker %} run-worker{% endif %} migrate openapi openapi-client db-up db-down{% if context.auth_enabled %} dev{% endif %}{% if context.auth_enabled %} keycloak-policy keycloak-reconcile keycloak-test keycloak-theme-test{% if context.web %} keycloak-theme-browser-test{% endif %}{% endif %}

BACKEND_MANIFEST := backend/Cargo.toml
MIGRATE_DATABASE_URL ?= postgres://app:app@localhost:{{ context.postgres_host_port }}/{{ context.app_crate }}
PLAYWRIGHT_BROWSERS_PATH := $(abspath $(or $(PLAYWRIGHT_BROWSERS_PATH),$(or $(XDG_CACHE_HOME),$(HOME)/.cache)/ms-playwright))
export PLAYWRIGHT_BROWSERS_PATH

setup:
	sh scripts/setup.sh

preflight:
	sh scripts/preflight.sh

fmt: preflight
	$(CARGO) fmt --manifest-path $(BACKEND_MANIFEST) --all --check

lint: preflight
	$(CARGO) clippy --manifest-path $(BACKEND_MANIFEST) --all-targets -- -D warnings

test: preflight
	$(CARGO) test --manifest-path $(BACKEND_MANIFEST) -- --include-ignored

test-scripts:
	python3 scripts/reconcile-env.test.py
	python3 scripts/lockfiles.test.py
	python3 scripts/mutants.test.py
	python3 scripts/contract-breaking.test.py
	python3 scripts/backend-image-inputs.test.py
	python3 scripts/backend-image-smoke.test.py
	python3 scripts/rust-builder.test.py
{% if context.auth_enabled %}	python3 -m unittest discover -s scripts/tests
	node --test scripts/tests/keycloak_accessibility.test.mjs scripts/tests/keycloak_theme_preferences.test.mjs scripts/tests/keycloak_theme_product.test.mjs
{% endif %}
{% if context.quality_strict %}	python3 scripts/check-markdown-links.test.py

{% endif %}{% if context.quality_strict %}ci:
	sh scripts/quality-gate.sh

{% endif %}check: preflight fmt lint test test-scripts{% if context.web %} check-web{% endif %}{% if context.mobile %} check-mobile{% endif %}

{% if context.web %}check-web: preflight
	cd web && corepack pnpm install --frozen-lockfile
	cd web && corepack pnpm build
	cd web && corepack pnpm lint
	cd web && corepack pnpm test

{% endif %}{% if context.mobile %}check-mobile: preflight
	cd mobile && corepack pnpm install --frozen-lockfile
	cd mobile && corepack pnpm run typecheck
	cd mobile && corepack pnpm lint
	cd mobile && corepack pnpm test

qa-setup: qa-android-setup

qa-android-setup:
	bash mobile/scripts/qa/android-sdk.sh

qa-ios-setup:
	bash mobile/scripts/qa/ios-setup.sh
	bash mobile/scripts/qa/ios-simulator.sh prepare

qa-android-build: qa-android-setup
	bash mobile/scripts/qa/build-android.sh

qa-ios-build: qa-ios-setup
	bash mobile/scripts/qa/build-ios.sh

ifeq ($(origin ANDROID_ENGINE),command line)
export BAUKIT_QA_ANDROID_ENGINE := $(ANDROID_ENGINE)
endif

qa-android-engine:
	@bash mobile/scripts/qa/android.sh version

e2e-android e2e-android-live: qa-android-engine

qa-android: qa-android-engine qa-android-setup
	bash mobile/scripts/qa/android.sh start
	@bash mobile/scripts/qa/android.sh version

qa-ios: qa-ios-setup
	bash mobile/scripts/qa/ios-env.sh start

e2e-android-live:
	bash mobile/scripts/qa/run-maestro.sh android

e2e-ios-live:
	bash mobile/scripts/qa/run-maestro.sh ios

e2e-mobile-live: e2e-android-live

e2e-android:
	@set -eu; \
		cleanup() { trap '' HUP INT TERM; status=$$1; python3 -c 'import os, signal, sys; os.setsid(); [signal.signal(name, signal.SIG_DFL) for name in (signal.SIGHUP, signal.SIGINT, signal.SIGTERM)]; os.execvp(sys.argv[1], sys.argv[1:])' $(MAKE) --no-print-directory qa-android-down || status=$$?; trap - EXIT; exit "$$status"; }; \
		trap 'cleanup "$$?"' EXIT; \
		trap 'cleanup 129' HUP; \
		trap 'cleanup 130' INT; \
		trap 'cleanup 143' TERM; \
		$(MAKE) --no-print-directory qa-android; \
		$(MAKE) --no-print-directory e2e-android-live

e2e-ios:
	@set -eu; \
		cleanup() { trap '' HUP INT TERM; status=$$1; $(MAKE) --no-print-directory qa-ios-down || status=$$?; trap - EXIT; exit "$$status"; }; \
		trap 'cleanup "$$?"' EXIT; \
		trap 'cleanup 129' HUP; \
		trap 'cleanup 130' INT; \
		trap 'cleanup 143' TERM; \
		$(MAKE) --no-print-directory qa-ios; \
		$(MAKE) --no-print-directory e2e-ios-live

e2e-mobile: e2e-android

qa-android-down:
	bash mobile/scripts/qa/android.sh stop

qa-ios-down:
	bash mobile/scripts/qa/ios-env.sh stop

qa-down:
	@bash mobile/scripts/qa/android.sh stop
	@bash mobile/scripts/qa/ios-env.sh stop

{% endif %}run: preflight
	{% if context.port_offset > 0 or context.service_ports_declared %}{{ context.app_env }}__HTTP__PORT={{ context.api_host_port }} {{ context.app_env }}__OPS__PORT={{ context.ops_host_port }} {% if context.auth_enabled %}{{ context.app_env }}__RATE_LIMIT__REDIS_URL=redis://127.0.0.1:{{ context.redis_host_port }}/ {% endif %}{% endif %}$(CARGO) run --manifest-path $(BACKEND_MANIFEST) -p {{ context.app_name }}-bin --bin api

{% if context.worker %}run-worker: preflight
	{% if context.port_offset > 0 or context.service_ports_declared %}{{ context.app_env }}__OPS__PORT={{ context.ops_host_port }} {% endif %}$(CARGO) run --manifest-path $(BACKEND_MANIFEST) -p {{ context.app_name }}-bin --bin worker

{% endif %}
migrate: preflight
	{{ context.app_env }}__DATABASE__URL="$(MIGRATE_DATABASE_URL)" $(CARGO) run --manifest-path $(BACKEND_MANIFEST) -p {{ context.app_name }}-bin --bin migrate

openapi: preflight
	sh scripts/openapi.sh

openapi-client:
	sh scripts/openapi-client.sh

db-up:
	docker compose up -d --wait postgres
	docker compose exec -T postgres psql -q -v ON_ERROR_STOP=1 -U postgres -d {{ context.app_crate }} -f /docker-entrypoint-initdb.d/20-app-role.sql

{% if context.auth_enabled %}keycloak-policy:
	python3 scripts/keycloak_policy.py --environment-class development

keycloak-test:
	python3 -m unittest discover -s scripts/tests

keycloak-theme-test:
	node --test scripts/tests/keycloak_accessibility.test.mjs scripts/tests/keycloak_theme_preferences.test.mjs scripts/tests/keycloak_theme_product.test.mjs

{% if context.web or context.pwa %}keycloak-theme-browser-test: keycloak-theme-test
{% if context.web %}	cd web && corepack pnpm install --frozen-lockfile
	cd web && corepack pnpm exec playwright install chromium
{% endif %}	sh scripts/test-keycloak-theme-patches.sh

{% endif %}

keycloak-reconcile: keycloak-policy
	docker compose up -d --wait keycloak
	python3 scripts/reconcile_keycloak.py

dev: keycloak-reconcile
	docker compose up -d --wait redis

{% endif %}
db-down:
	docker compose down

sim: preflight
	$(CARGO) test --manifest-path $(BACKEND_MANIFEST) -p {{ context.app_name }}-bin --test integration simulation

sim-long: preflight
	BAUKIT_SIM_SEEDS="$${BAUKIT_SIM_SEEDS:-100000}" $(CARGO) test --locked --release \
	  --manifest-path $(BACKEND_MANIFEST) -p {{ context.app_name }}-bin --test integration simulation

lockfiles: preflight
	sh scripts/lockfiles.sh

# cargo-mutants on the whole backend, or on the lines changed since origin/main with no time budget.
mutants:
	python3 scripts/mutants.py full

mutants-diff:
	python3 scripts/mutants.py diff --no-budget

{% if context.web or context.mobile %}STRYKER = corepack pnpm --package=@stryker-mutator/core@10.1.1 --package=@stryker-mutator/$(1)-runner@10.1.1 dlx stryker run

ts-mutants:
{% if context.web %}	cd web && corepack pnpm install --frozen-lockfile && $(call STRYKER,vitest)
{% endif %}{% if context.mobile %}	cd mobile && corepack pnpm install --frozen-lockfile && $(call STRYKER,jest)
{% endif %}
{% endif %}models-inductive:
	sh scripts/models-inductive.sh

contract-breaking:
	python3 scripts/contract-breaking.py

include make/baukit.mk
