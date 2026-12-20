CARGO ?= cargo
AGENTPACK_INSTALL_DIR ?= $(HOME)/.local/bin
RUST_RELEASE_OUTPUT ?= dist/local
RELEASE_BRANCH ?= dev
VERSION := $(shell sh scripts/build-version.sh)
ifeq ($(OS),Windows_NT)
EXE := .exe
endif

.PHONY: help all build release install uninstall check-clean fmt fmt-check lint test ci ci-full check-release-targets hooks release-check ui-install ui-lint ui-typecheck ui-test ui-build ui-bundle ui-stage ui-e2e ui-smoke artifact dev-deploy local-release public-smoke host-smoke rust-release ship-minor ship-patch ship-dev
.DEFAULT_GOAL := help

help:
	@echo "build            build the Rust host"
	@echo "release          build the native Rust release archive"
	@echo "rust-release     build a release matrix with RUST_RELEASE_ARGS"
	@echo "install          install the native archive in AGENTPACK_INSTALL_DIR"
	@echo "release-check    verify the native archive, installers, WAL and served UI"
	@echo "local-release    build archives and install on HOSTS"
	@echo "dev-deploy       install a qualified archive set using RUST_RELEASE_OUTPUT"
	@echo "ci, ci-full      run the Rust host and release checks"
	@echo "ui-bundle        build the standalone UI in UI_BUNDLE_DIR"

all: release

build:
	cd rustlibs && AGENTPACK_VERSION="$(VERSION)" $(CARGO) build --locked -p ap-host
	mkdir -p bin
	cp rustlibs/target/debug/ap-host$(EXE) bin/ap$(EXE)

release:
	target=$$(python3 -B -c 'import runpy; print(runpy.run_path("scripts/qualify-rust-host.py")["native_target"]())') && \
	    $(MAKE) rust-release RUST_RELEASE_ARGS="--target $$target --ui \"$(RUST_RELEASE_UI)\" --libraries \"$(RUST_RELEASE_LIBRARIES)\" --output \"$(RUST_RELEASE_OUTPUT)\""

rust-release:
	python3 scripts/rust-release.py build --version "$(VERSION)" $(RUST_RELEASE_ARGS)

install: release
	AGENTPACK_INSTALL_ARCHIVES="$(abspath $(RUST_RELEASE_OUTPUT))" \
	    AGENTPACK_INSTALL_DIR="$(AGENTPACK_INSTALL_DIR)" sh "$(RUST_RELEASE_OUTPUT)/agentpack-installer.sh"

uninstall:
	rm -f "$(AGENTPACK_INSTALL_DIR)/ap$(EXE)"

release-check: ui-smoke
	python3 -B scripts/test_rust_release.py

ui-smoke: release
	python3 -B scripts/qualify-rust-host.py --candidate "$(RUST_RELEASE_OUTPUT)" --version "$(VERSION)"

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
	cd rustlibs && $(CARGO) test --locked -p ap-host route_table_covers_mux

check-release-targets:
	bash scripts/check-release-targets.sh

ci: check-release-targets lint host-smoke
	python3 -B scripts/test_rust_release.py
	python3 -B scripts/test_host_parity.py
	python3 -B scripts/host-parity.py
	python3 -B rustlibs/secrets/gitleaks/generate.py --check

ci-full: ci test
	python3 -B scripts/host-parity.py --cutover

hooks:
	git config core.hooksPath .githooks

ui-install:
	cd ui && bun install --frozen-lockfile

ui-lint: ui-install
	cd ui && bun run lint

ui-typecheck: ui-install
	cd ui && bun run typecheck

ui-test: ui-install
	cd ui && bun run test

ui-build: ui-install
	cd ui && bun run build

UI_BUNDLE_DIR ?= .build/ui-payload

ui-bundle: ui-build
	bun ui/scripts/bundle.ts ui/dist "$(UI_BUNDLE_DIR)" --activate

ui-stage: ui-bundle

ui-e2e: ui-build
	cd rustlibs && $(CARGO) build --locked --target-dir target -p ap-host -p ap_db
	cd ui && AGENTPACK_UI_E2E_RUST=1 bun run e2e

artifact: release-check

local-release:
	RUST_RELEASE_UI="$(RUST_RELEASE_UI)" RUST_RELEASE_LIBRARIES="$(RUST_RELEASE_LIBRARIES)" \
	    RUST_RELEASE_OUTPUT="$(RUST_RELEASE_OUTPUT)" ./scripts/local-release.sh $(HOSTS)
	$(MAKE) public-smoke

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

ship-minor ship-patch: check-clean ci-full
	@set -e; \
	base=$$(git describe --tags --abbrev=0 --match 'v[0-9]*' --exclude '*-*'); \
	tag=$$(printf '%s\n' "$$base" | awk -F. -v target='$@' '{ if (target=="ship-minor") { $$2++; $$3=0 } else { $$3++ } print $$1 "." $$2 "." $$3 }'); \
	git tag -a "$$tag" -m "$$tag"; \
	git push --atomic origin "$(RELEASE_BRANCH)" "refs/tags/$$tag"

ship-dev: check-clean ci-full
	@set -e; \
	version='$(VERSION)'; tag=v$${version%%+*}; \
	case "$$tag" in *-dev.*) ;; *) echo 'HEAD is already a stable release'; exit 1;; esac; \
	git tag -a "$$tag" -m "$$tag"; \
	git push origin "refs/tags/$$tag"
