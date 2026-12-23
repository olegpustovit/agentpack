CARGO ?= cargo
AGENTPACK_INSTALL_DIR ?= $(HOME)/.local/bin
RUST_RELEASE_OUTPUT ?= dist/local
# The release scripts need Python 3.10+; /usr/bin/python3 on macOS is 3.9 and often first on PATH.
PYTHON ?= $(firstword $(foreach v,3.14 3.13 3.12 3.11 3.10,$(shell command -v python$(v) 2>/dev/null)) python3)
# Heavy targets take one of AP_BUILD_SLOTS machine-wide build slots (scripts/build-slot.py).
SLOT := $(PYTHON) -B "$(CURDIR)/scripts/build-slot.py"
CARGO_TARGET_DIR ?= rustlibs/target
APP_PROFILE ?= debug
COUNTING ?=
APP_FEATURES ?=
APP_PRODUCTS = $(abspath $(CARGO_TARGET_DIR))/$(APP_PROFILE)
APP_CARGO_PROFILE = $(if $(filter debug,$(APP_PROFILE)),,$(if $(filter release,$(APP_PROFILE)),--release,--profile $(APP_PROFILE)))
APP_COUNTING = $(if $(filter 1,$(COUNTING)),--features counting)
APP_BIN_FEATURES = $(strip $(if $(filter 1,$(COUNTING)),counting) $(if $(filter debug,$(APP_PROFILE)),fixtures) $(APP_FEATURES))
APP_BIN_FEATURES_FLAG = $(if $(APP_BIN_FEATURES),--features "$(APP_BIN_FEATURES)")
APP_BUILD_CMD = build
# The shipped app names its sources without the folders of the machine that built it.
APP_PATHS_ENV = $(if $(filter app,$(APP_PROFILE)),RUSTFLAGS="$$RUSTFLAGS --remap-path-prefix=$${CARGO_HOME:-$$HOME/.cargo}/registry/src/index.crates.io-1949cf8c6b5b557f/= --remap-path-prefix=$(CURDIR)/= $(APP_CODEGEN)")
APP_BUNDLE_DIR = $(abspath $(CARGO_TARGET_DIR))/bundle
MACOS_APP_INSTALL_DIR ?= /Applications
MACOS_ARCHIVES ?= dist
MACOS_DMG_DIR ?= .release-assets/macos
MACOS_DMG_MODE ?= --release
MACOS_NOTARY_PROFILE ?= agentpack

ifeq ($(shell uname -s),Darwin)
APP_PXUI_LIB = libpxui.dylib
APP_PXUI_ABI = libpxui.2.dylib
APP_SDL = $(abspath $(CARGO_TARGET_DIR))/sdl/lib/libSDL3.a
APP_SDL_ENV = AGENTPACK_SDL_ARCHIVE="$(APP_SDL)" PKG_CONFIG="$(CURDIR)/scripts/pkg-config-static.sh" PKG_CONFIG_PATH="$(dir $(APP_SDL))pkgconfig"
else
APP_PXUI_LIB = libpxui.so
APP_PXUI_ABI = libpxui.so.2
ifeq ($(shell uname -s),Linux)
# The Ubuntu 24.04 release loader supports RELR. Use rustc's bundled lld on both architectures.
APP_BUILD_CMD = $(if $(filter app,$(APP_PROFILE)),rustc,build)
# Repeated code becomes shared functions, as on arm64 by default; on x86-64 that needs code without a red zone.
APP_CODEGEN = $(if $(filter x86_64,$(shell uname -m)),-C no-redzone=yes)
APP_RELR_FLAGS = -- $(if $(APP_CODEGEN),-C llvm-args=-enable-machine-outliner=always) -C "link-arg=-B$$("$${RUSTC:-rustc}" --print target-libdir)/../bin/gcc-ld" -C link-arg=-fuse-ld=lld -C link-arg=-Wl,-z,pack-relative-relocs,--icf=all -C link-arg=-Wl,--no-eh-frame-hdr,-T,$(CURDIR)/linux/no-unwind.ld
APP_LINK_FLAGS = $(if $(filter app,$(APP_PROFILE)),$(APP_RELR_FLAGS))
APP_STRIP = $(if $(filter app,$(APP_PROFILE)),strip --remove-section=.comment "$(APP_PRODUCTS)/agentpack-app")
endif
endif

VERSION := $(shell sh scripts/build-version.sh)
ifeq ($(OS),Windows_NT)
EXE := .exe
endif

.PHONY: help all build release install uninstall check-clean fmt fmt-check lint test ci ci-full ci-full-run gate hotfix app-hotfix hotfix-rollout check-release-targets hooks release-check artifact dev-deploy local-release publish-release public-smoke host-smoke rust-release ship-minor ship-patch ship-dev
.PHONY: app-lib app-build app-run app-test app-perf app-perf-idle check-app-counting app-bundle app-install dmg apns-key
.DEFAULT_GOAL := help

help:
	@echo "build            build the Rust host"
	@echo "release          build the native Rust release archive"
	@echo "rust-release     build a release matrix with RUST_RELEASE_ARGS"
	@echo "install          install the native archive in AGENTPACK_INSTALL_DIR"
	@echo "release-check    verify the native archive, installers, WAL and gateway startup"
	@echo "local-release    build archives and install on HOSTS"
	@echo "publish-release  build, sign, notarize and publish the tagged HEAD from this Mac"
	@echo "dev-deploy       install a qualified archive set using RUST_RELEASE_OUTPUT"
	@echo "ci               run the Rust host and release checks"
	@echo "ci-full          also run the host and native app suites and pxui gate"
	@echo "gate             ci-full, skipped when this clean tree already passed it"
	@echo "hotfix           TEST=\"name ...\": test, build and swap this machine's ap"
	@echo "app-hotfix       build the desktop app and swap it in here and on APP_HOTFIX_HOSTS"
	@echo "hotfix-rollout   swap every machine (HOTFIX_HOSTS), then gate, tag and push; TEST=\"NAME...\" runs first"

	@echo "app-bundle       assemble the local macOS app with a qualified host archive"
	@echo "app-install      install the local macOS app (FORCE=1 to replace it)"
	@echo "dmg              sign and notarize the macOS disk image"

all: release

build:
	cd rustlibs && AGENTPACK_VERSION="$(VERSION)" $(CARGO) build --locked -p ap-host --target-dir "$(abspath $(CARGO_TARGET_DIR))"
	mkdir -p bin
	cp "$(abspath $(CARGO_TARGET_DIR))/debug/ap-host$(EXE)" bin/ap$(EXE)

pxui/Cargo.toml:
	git submodule update --init pxui

app-lib: pxui/Cargo.toml
	cd pxui && PXUI_CONSUMER_DEFAULT_STACK=1 $(SLOT) $(CARGO) build --locked -p pxui_dylib $(APP_CARGO_PROFILE) $(APP_COUNTING) --config 'profile.app.inherits="release"' --config 'profile.hotfix.inherits="release"' --config 'profile.hotfix.lto=false' --config 'profile.hotfix.incremental=true' --config 'profile.hotfix.codegen-units=256' --target-dir "$(abspath $(CARGO_TARGET_DIR))"
	@test "$$(readlink "$(APP_PRODUCTS)/$(APP_PXUI_ABI)")" = "$(APP_PXUI_LIB)" || ln -sfn "$(APP_PXUI_LIB)" "$(APP_PRODUCTS)/$(APP_PXUI_ABI)"

ifneq ($(APP_SDL),)
pxui/packaging/sdl3.lock: | pxui/Cargo.toml
	@test -f "$@"

$(APP_SDL): scripts/build-sdl-macos.sh pxui/packaging/sdl3.lock
	$(SLOT) sh scripts/build-sdl-macos.sh "$(abspath $(CARGO_TARGET_DIR))"
endif

app-build: app-lib $(APP_SDL)
	cd rustlibs && $(SLOT) env PXUI_CONSUMER_DEFAULT_STACK=1 $(APP_PATHS_ENV) $(APP_SDL_ENV) $(CARGO) $(APP_BUILD_CMD) --locked -p app_bin --bin agentpack-app $(APP_CARGO_PROFILE) $(APP_BIN_FEATURES_FLAG) --target-dir "$(abspath $(CARGO_TARGET_DIR))" $(APP_LINK_FLAGS)
	$(APP_STRIP)

app-run: app-build
	"$(APP_PRODUCTS)/agentpack-app"

app-test:
ifeq ($(shell uname -s),Linux)
	@printf '\043include <vulkan/vulkan.h>\n' | $(CC) $(CPPFLAGS) -E -x c - >/dev/null 2>&1 || { \
	    echo 'Install the Vulkan development headers (libvulkan-dev on Debian/Ubuntu, vulkan-headers on Fedora).' >&2; exit 1; }
	@display=$${WAYLAND_DISPLAY:-wayland-0}; \
	case "$$display" in /*) ;; *) display="$${XDG_RUNTIME_DIR:?Set XDG_RUNTIME_DIR for a Wayland session or headless Weston}/$$display" ;; esac; \
	test -S "$$display" || { echo 'Start a Wayland session or headless Weston and set WAYLAND_DISPLAY and XDG_RUNTIME_DIR.' >&2; exit 1; }
endif
	$(MAKE) --no-print-directory app-lib $(APP_SDL) APP_PROFILE=debug COUNTING=0
	set -e; cd rustlibs; export CARGO_TARGET_DIR="$(abspath $(CARGO_TARGET_DIR))" AP_T_ALLOW_SKIP=0; \
	    for crate in ap_thread app_core app_ui app_bin; do \
	        env PXUI_CONSUMER_DEFAULT_STACK=1 $(APP_SDL_ENV) $(CARGO) t -p $$crate; \
	    done
	@# pxui changes only with its pin: a clean tree that passed with this compiler is not gated again.
	@set -e; cd pxui; passed="$$(git rev-parse --absolute-git-dir)/gate-$$(git rev-parse 'HEAD^{tree}')-$$(rustc -V | tr -dc 'a-z0-9.')"; \
	clean() { git diff-index --quiet HEAD --; }; \
	if [ -f "$$passed" ] && clean; then echo "gate: this pxui already passed"; else \
	    CARGO_TARGET_DIR="$(abspath $(CARGO_TARGET_DIR))" $(APP_SDL_ENV) $(CARGO) run --locked -p gate -- all; \
	    if clean; then touch "$$passed"; fi; \
	fi

app-bundle:
	CARGO_TARGET_DIR="$(abspath $(CARGO_TARGET_DIR))" PYTHON="$(PYTHON)" \
	    ./scripts/build-macos-dmg.sh --bundle "$(VERSION)" "$(MACOS_ARCHIVES)" "$(APP_BUNDLE_DIR)"

app-install:
	@if [ "$(FORCE)" != 1 ] && { [ -e "$(MACOS_APP_INSTALL_DIR)/Agentpack.app" ] || [ -L "$(MACOS_APP_INSTALL_DIR)/Agentpack.app" ]; }; then \
	    echo "$(MACOS_APP_INSTALL_DIR)/Agentpack.app already exists. Set FORCE=1 to replace it." >&2; exit 1; \
	fi
	$(MAKE) app-bundle
	$(PYTHON) -B scripts/rust-release.py install-macos-app "$(APP_BUNDLE_DIR)/Agentpack.app" \
	    "$(MACOS_APP_INSTALL_DIR)/Agentpack.app" $(if $(filter 1,$(FORCE)),--force)

dmg:
	CARGO_TARGET_DIR="$(abspath $(CARGO_TARGET_DIR))" PYTHON="$(PYTHON)" MACOS_NOTARY_PROFILE="$(MACOS_NOTARY_PROFILE)" \
	    ./scripts/build-macos-dmg.sh "$(MACOS_DMG_MODE)" "$(VERSION)" "$(MACOS_ARCHIVES)" "$(MACOS_DMG_DIR)"

# Installs the Vault "Apple" secret's APNs key on this machine's gateway (run it on Main).
apns-key:
	@test -n "$$APNS_KEY_ID" && test -n "$$APNS_KEY_P8" && test -n "$$APPLE_TEAM_ID" || \
	    { echo 'APNS_KEY_ID, APNS_KEY_P8 and APPLE_TEAM_ID are not set: name the Vault secret "Apple" in this chat first.' >&2; exit 1; }
	@printf '%s' "$$APNS_KEY_P8" | base64 --decode | ap gateway push apns-key "$$APNS_KEY_ID" "$$APPLE_TEAM_ID" space.microapps.agentpack

app-perf: override APP_PROFILE = release
# Line tables name what allocated.
app-perf: export CARGO_PROFILE_RELEASE_STRIP = none
app-perf: override COUNTING = 1
app-perf: app-build
	@result=0; \
	    "$(APP_PRODUCTS)/agentpack-app" --performance-check || result=1; \
	    "$(APP_PRODUCTS)/agentpack-app" --performance-idle-fixture || result=1; \
	    "$(APP_PRODUCTS)/agentpack-app" --performance-session-list || result=1; \
	    "$(APP_PRODUCTS)/agentpack-app" --performance-build-history || result=1; \
	    "$(APP_PRODUCTS)/agentpack-app" --performance-history-prepend || result=1; \
	    "$(APP_PRODUCTS)/agentpack-app" --performance-new-session || result=1; \
	    "$(APP_PRODUCTS)/agentpack-app" --performance-browse-folders || result=1; \
	    "$(APP_PRODUCTS)/agentpack-app" --performance-github-session || result=1; \
	    "$(APP_PRODUCTS)/agentpack-app" --performance-start-packages || result=1; \
	    "$(APP_PRODUCTS)/agentpack-app" --performance-chat-git || result=1; \
	    "$(APP_PRODUCTS)/agentpack-app" --performance-chat-git-conflict || result=1; \
	    "$(APP_PRODUCTS)/agentpack-app" --performance-crew-dispatch || result=1; \
	    "$(APP_PRODUCTS)/agentpack-app" --performance-session-visibility || result=1; \
	    "$(APP_PRODUCTS)/agentpack-app" --performance-palette || result=1; \
	    "$(APP_PRODUCTS)/agentpack-app" --performance-session-menu || result=1; \
	    "$(APP_PRODUCTS)/agentpack-app" --performance-session-move || result=1; \
	    "$(APP_PRODUCTS)/agentpack-app" --performance-loading || result=1; \
	    "$(APP_PRODUCTS)/agentpack-app" --performance-gateway-claim || result=1; \
	    "$(APP_PRODUCTS)/agentpack-app" --performance-gateway-sign-in || result=1; \
	    "$(APP_PRODUCTS)/agentpack-app" --performance-gateway-unreachable || result=1; \
	    "$(APP_PRODUCTS)/agentpack-app" --performance-live-events-paused || result=1; \
	    "$(APP_PRODUCTS)/agentpack-app" --performance-cold-start-snapshot || result=1; \
	    "$(APP_PRODUCTS)/agentpack-app" --performance-cold-start || result=1; \
	    "$(APP_PRODUCTS)/agentpack-app" --performance-memory || result=1; \
	    "$(APP_PRODUCTS)/agentpack-app" --performance-terminal || result=1; \
	    "$(APP_PRODUCTS)/agentpack-app" --performance-chat-stream || result=1; \
	    "$(APP_PRODUCTS)/agentpack-app" --performance-project-snapshots || result=1; \
	    "$(APP_PRODUCTS)/agentpack-app" --performance-project-local-items || result=1; \
	    "$(APP_PRODUCTS)/agentpack-app" --performance-project-packages || result=1; \
	    "$(APP_PRODUCTS)/agentpack-app" --performance-project-apps || result=1; \
	    "$(APP_PRODUCTS)/agentpack-app" --performance-project-environment || result=1; \
	    "$(APP_PRODUCTS)/agentpack-app" --performance-usage || result=1; \
	    "$(APP_PRODUCTS)/agentpack-app" --performance-machines || result=1; \
	    "$(APP_PRODUCTS)/agentpack-app" --performance-machine || result=1; \
	    "$(APP_PRODUCTS)/agentpack-app" --performance-settings || result=1; \
	    "$(APP_PRODUCTS)/agentpack-app" --performance-settings-push || result=1; \
	    "$(APP_PRODUCTS)/agentpack-app" --performance-settings-theme || result=1; \
	    "$(APP_PRODUCTS)/agentpack-app" --performance-public-access || result=1; \
	    "$(APP_PRODUCTS)/agentpack-app" --performance-problems || result=1; \
	    "$(APP_PRODUCTS)/agentpack-app" --performance-problem-detail || result=1; \
	    "$(APP_PRODUCTS)/agentpack-app" --performance-vault || result=1; \
	    "$(APP_PRODUCTS)/agentpack-app" --performance-vault-secret || result=1; \
	    "$(APP_PRODUCTS)/agentpack-app" --performance-vault-return || result=1; \
	    "$(APP_PRODUCTS)/agentpack-app" --performance-git-identities || result=1; \
	    "$(APP_PRODUCTS)/agentpack-app" --performance-connections || result=1; \
	    "$(APP_PRODUCTS)/agentpack-app" --performance-omp || result=1; \
	    "$(APP_PRODUCTS)/agentpack-app" --performance-omp-models || result=1; \
	    "$(APP_PRODUCTS)/agentpack-app" --performance-memory-ledger || result=1; \
	    "$(APP_PRODUCTS)/agentpack-app" --performance-agents || result=1; \
	    "$(APP_PRODUCTS)/agentpack-app" --performance-crew || result=1; \
	    "$(APP_PRODUCTS)/agentpack-app" --performance-crew-menu || result=1; \
	    "$(APP_PRODUCTS)/agentpack-app" --performance-crew-thread || result=1; \
	    "$(APP_PRODUCTS)/agentpack-app" --performance-crew-offline || result=1; \
	    "$(APP_PRODUCTS)/agentpack-app" --performance-crew-asks || result=1; \
	    "$(APP_PRODUCTS)/agentpack-app" --performance-crew-choice || result=1; \
	    "$(APP_PRODUCTS)/agentpack-app" --performance-crew-new-thread || result=1; \
	    "$(APP_PRODUCTS)/agentpack-app" --performance-crew-agent || result=1; \
	    "$(APP_PRODUCTS)/agentpack-app" --performance-crew-editor || result=1; \
	    for scenario in fixture-chat-stream fixture-long-chat-stream mixed-chat-stream long-chat image-cache fling text-typing composer-hints requests chat-sign-in working inspector quick-look goal review chat-transcript chat-file older-new-session older-omp-models older-machine older-settings older-vault system-retry; do \
	        "$(APP_PRODUCTS)/agentpack-app" --performance-$$scenario || result=1; \
	    done; \
	    exit $$result

app-perf-idle: override APP_PROFILE = release
app-perf-idle: override COUNTING = 1
app-perf-idle: app-build
	"$(APP_PRODUCTS)/agentpack-app" --performance-idle-600

check-app-counting:
	@features=$$(cd rustlibs && $(CARGO) tree --locked -p app_bin --target all -e normal,features -i mem_sys --prefix none) || exit $$?; \
	    if printf '%s\n' "$$features" | grep -qx 'mem_sys feature "counting"'; then \
	        echo 'A normal dependency enables mem_sys/counting in the shipping app' >&2; exit 1; \
	    fi

release:
	target=$$($(PYTHON) -B -c 'import runpy; print(runpy.run_path("scripts/qualify-rust-host.py")["native_target"]())') && \
	    $(MAKE) rust-release RUST_RELEASE_ARGS="--target $$target --libraries \"$(RUST_RELEASE_LIBRARIES)\" --output \"$(RUST_RELEASE_OUTPUT)\""

rust-release:
	$(PYTHON) scripts/rust-release.py build --version "$(VERSION)" $(RUST_RELEASE_ARGS)

install: release
	AGENTPACK_INSTALL_ARCHIVES="$(abspath $(RUST_RELEASE_OUTPUT))" \
	    AGENTPACK_INSTALL_DIR="$(AGENTPACK_INSTALL_DIR)" sh "$(RUST_RELEASE_OUTPUT)/agentpack-installer.sh"

uninstall:
	rm -f "$(AGENTPACK_INSTALL_DIR)/ap$(EXE)"

release-check: release
	$(PYTHON) -B scripts/test_rust_release.py
	$(PYTHON) -B scripts/qualify-rust-host.py --candidate "$(RUST_RELEASE_OUTPUT)" --version "$(VERSION)"

fmt:
	cd rustlibs && $(CARGO) fmt --all

fmt-check:
	cd rustlibs && $(CARGO) fmt --all -- --check

lint:
	cd rustlibs && $(CARGO) check --locked -p ap-host --tests

# Plain cargo test would run against the developer's real HOME and agent sign-ins.
test:
	cd rustlibs && bash ../scripts/test-host.sh

host-smoke:
	cd rustlibs && AP_T_ALLOW_SKIP=1 $(CARGO) t -p ap-host route_table_covers_mux

check-release-targets:
	bash scripts/check-release-targets.sh

ci: check-release-targets lint host-smoke check-app-counting
	sh scripts/check-pxui-remote.sh
	bash scripts/check-app-deps.sh
	$(PYTHON) -B scripts/test_app_deps.py
	$(PYTHON) -B ios/test_ios.py
	$(PYTHON) -B scripts/test_rust_release.py
	$(PYTHON) -B scripts/test_host_parity.py
	$(PYTHON) -B scripts/host-parity.py
	$(PYTHON) -B rustlibs/secrets/gitleaks/generate.py --check

ci-full:
	$(SLOT) $(MAKE) --no-print-directory ci-full-run

ci-full-run: app-test ci test
	$(PYTHON) -B scripts/host-parity.py --cutover
	sh scripts/gate.sh stamp

# A clean tree that already passed ci-full (here or in the pre-push hook) is not gated again.
gate:
	@sh scripts/gate.sh check || $(MAKE) --no-print-directory ci-full

hotfix:
	$(SLOT) sh scripts/hotfix.sh local $(TEST)

APP_HOTFIX_HOSTS ?= olegs-macbook-air
app-hotfix:
	bash scripts/app-hotfix.sh $(if $(filter Darwin,$(shell uname -s)),$(APP_HOTFIX_HOSTS))

hotfix-rollout:
	$(SLOT) env TEST="$(TEST)" sh scripts/hotfix.sh rollout

hooks:
	git config core.hooksPath .githooks

artifact: release-check

local-release:
	RUST_RELEASE_LIBRARIES="$(RUST_RELEASE_LIBRARIES)" \
	    RUST_RELEASE_OUTPUT="$(RUST_RELEASE_OUTPUT)" ./scripts/local-release.sh $(HOSTS)
	$(MAKE) public-smoke

publish-release:
	bash scripts/publish-release.sh

dev-deploy:
	./scripts/local-release.sh --check-cutover-only oracle-vm $(HOSTS)
	./scripts/deploy-gateway.sh "$(RUST_RELEASE_OUTPUT)"
	AGENTPACK_INSTALL_ARCHIVES="$(abspath $(RUST_RELEASE_OUTPUT))" AGENTPACK_RESTART_SERVICE=1 \
	    AGENTPACK_INSTALL_DIR="$(AGENTPACK_INSTALL_DIR)" sh "$(RUST_RELEASE_OUTPUT)/agentpack-installer.sh"
	./scripts/local-release.sh --install-only "$(RUST_RELEASE_OUTPUT)" $(HOSTS)
	$(MAKE) public-smoke

public-smoke:
	curl --fail --silent --show-error --max-time 20 https://agentpack.microapps.space/api/status | grep -q claimed

check-clean:
	@git diff-index --quiet HEAD -- || (echo "error: dirty working tree (commit or stash first)"; exit 1)

ship-minor ship-patch: check-clean gate
	sh scripts/ship.sh push $(subst ship-,,$@)

ship-dev: check-clean gate
	@set -e; \
	version='$(VERSION)'; tag=v$${version%%+*}; \
	case "$$tag" in *-dev.*) ;; *) echo 'HEAD is already a stable release'; exit 1;; esac; \
	git tag -a "$$tag" -m "$$tag"; \
	git push origin "refs/tags/$$tag"

.PHONY: ios-build ios-run testflight
IOS_PROFILE ?= release
IOS_SDK ?= $(if $(filter simulator,$(IOS_DEVICE)),iphonesimulator,iphoneos)
ios-build:
	IOS_SDK=$(IOS_SDK) IOS_DEVICE=$(IOS_DEVICE) $(PYTHON) ios/ios.py build --profile $(if $(PROFILE),$(PROFILE),$(IOS_PROFILE)) --sdk $(IOS_SDK)
ios-run:
	IOS_DEVICE=$(if $(IOS_DEVICE),$(IOS_DEVICE),simulator) IOS_SDK= $(PYTHON) ios/ios.py run --profile $(if $(PROFILE),$(PROFILE),$(IOS_PROFILE))
testflight:
	@test -n "$(VERSION)" && test -n "$(BUILD)" || (echo "VERSION= and BUILD= required" >&2; exit 1)
	$(PYTHON) ios/asc.py preflight
	$(PYTHON) ios/ios.py archive --distribution app-store --marketing-version $(VERSION) --build-number $(BUILD) --upload
	$(PYTHON) ios/asc.py wait IOS $(VERSION) $(BUILD)
	$(PYTHON) ios/asc.py testflight IOS $(VERSION) $(BUILD) ios/WhatToTest.txt
