.PHONY: qa-setup qa-android-setup qa-ios-setup qa-android-build qa-ios-build qa-android-engine qa-android qa-ios e2e-mobile e2e-mobile-live e2e-android e2e-android-live e2e-ios e2e-ios-live qa-android-down qa-ios-down qa-down

qa-setup: qa-android-setup

qa-android-setup:
	bash scripts/qa/android-sdk.sh

qa-ios-setup:
	bash scripts/qa/ios-setup.sh
	bash scripts/qa/ios-simulator.sh prepare

qa-android-build: qa-android-setup
	bash scripts/qa/build-android.sh

qa-ios-build: qa-ios-setup
	bash scripts/qa/build-ios.sh

ifeq ($(origin ANDROID_ENGINE),command line)
export BAUKIT_QA_ANDROID_ENGINE := $(ANDROID_ENGINE)
endif

qa-android-engine:
	@bash scripts/qa/android.sh version

e2e-android e2e-android-live: qa-android-engine

qa-android: qa-android-engine qa-android-setup
	bash scripts/qa/android.sh start
	@bash scripts/qa/android.sh version

qa-ios: qa-ios-setup
	bash scripts/qa/ios-env.sh start

e2e-android-live:
	bash scripts/qa/run-maestro.sh android

e2e-ios-live:
	bash scripts/qa/run-maestro.sh ios

e2e-mobile-live: e2e-android-live

e2e-android:
	@set -eu; \
		export BAUKIT_QA_DEVICE_OWNER_PID="$${BAUKIT_QA_DEVICE_OWNER_PID:-$$$$}"; \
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
	bash scripts/qa/android.sh stop

qa-ios-down:
	bash scripts/qa/ios-env.sh stop

qa-down:
	@bash scripts/qa/android.sh stop
	@bash scripts/qa/ios-env.sh stop
