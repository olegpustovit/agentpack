CARGO ?= cargo
AGENTPACK_INSTALL_DIR ?= $(HOME)/.local/bin
RUST_RELEASE_OUTPUT ?= dist/local
# Python 3.11 supplies tomllib and hashlib.file_digest for the release tools.
PYTHON ?= $(firstword $(foreach v,3.14 3.13 3.12 3.11,$(shell command -v python$(v) 2>/dev/null)) python3)
SLOT := $(PYTHON) -B "$(CURDIR)/scripts/build-slot.py"
CARGO_TARGET_DIR ?= $(CURDIR)/rustlibs/target
export CARGO_TARGET_DIR := $(abspath $(CARGO_TARGET_DIR))
VERSION := $(shell sh scripts/build-version.sh)
ifeq ($(OS),Windows_NT)
EXE := .exe
INSTALLER = pwsh -NoLogo -NoProfile -File "$(RUST_RELEASE_OUTPUT)/agentpack-installer.ps1"
else
INSTALLER = sh "$(RUST_RELEASE_OUTPUT)/agentpack-installer.sh"
endif

.PHONY: help all build release rust-release install uninstall release-check artifact fmt fmt-check lint test test-release check-release-targets ci ci-full ci-full-run gate bench-startup hooks check-clean ship-minor ship-patch ship-dev publish-release
.DEFAULT_GOAL := help

help:
	@printf '%s\n' \
	    'make build          Build the development CLI in bin/' \
	    'make release        Build a local CLI archive and installers in dist/local/' \
	    'make release-check  Build and qualify a local archive with the installers' \
	    'make install        Install the local CLI archive into $$HOME/.local/bin' \
	    'make test           Run package and launcher tests with isolated homes' \
	    'make test-release   Check release packaging and pins without building Rust' \
	    'make bench-startup  Measure CLI startup on Linux ARM64' \
	    'make ci-full        Run the package CLI pre-push gate' \
	    'make rust-release   Build from published pins using RUST_RELEASE_ARGS' \
	    'make publish-release  Build or assemble independently pinned archives and publish'

all: release

build:
	cd rustlibs && AGENTPACK_VERSION="$(VERSION)" $(CARGO) build --locked -p ap-host --bin agentpack
	mkdir -p bin
	cp "$(CARGO_TARGET_DIR)/debug/agentpack$(EXE)" "bin/agentpack$(EXE)"

release:
	$(PYTHON) -B scripts/rust-release.py build --version "$(VERSION)" --local --output "$(RUST_RELEASE_OUTPUT)"

rust-release:
	$(PYTHON) -B scripts/rust-release.py build --version "$(VERSION)" $(RUST_RELEASE_ARGS)

install: release
	AGENTPACK_INSTALL_ARCHIVES="$(abspath $(RUST_RELEASE_OUTPUT))" \
	    AGENTPACK_INSTALL_DIR="$(AGENTPACK_INSTALL_DIR)" $(INSTALLER)

uninstall:
	@if cmp -s "$(AGENTPACK_INSTALL_DIR)/agentpack$(EXE)" "$(AGENTPACK_INSTALL_DIR)/ap$(EXE)"; then \
	    rm -f "$(AGENTPACK_INSTALL_DIR)/ap$(EXE)"; fi
	rm -f "$(AGENTPACK_INSTALL_DIR)/agentpack$(EXE)"

release-check: release test-release
	$(PYTHON) -B scripts/qualify-rust-host.py --candidate "$(RUST_RELEASE_OUTPUT)" --version "$(VERSION)" --local

artifact: release-check

fmt:
	cd rustlibs && $(CARGO) fmt --all

fmt-check:
	cd rustlibs && $(CARGO) fmt --all -- --check

lint:
	cd rustlibs && $(CARGO) check --locked -p ap-host --tests
	cd rustlibs && $(CARGO) run --locked -p ap_gate -- deps

# The test runner isolates home directories and enables native package and launcher tests.
test:
	cd rustlibs && bash ../scripts/test-host.sh

check-release-targets:
	bash scripts/check-release-targets.sh

test-release: check-release-targets
	$(PYTHON) -B -m unittest discover -s scripts -p 'test_*.py'

ci: lint test-release

ci-full:
	$(SLOT) $(MAKE) --no-print-directory ci-full-run

ci-full-run: ci test
	sh scripts/gate.sh stamp

gate:
	@sh scripts/gate.sh check || $(MAKE) --no-print-directory ci-full

bench-startup:
	bash scripts/bench-startup.sh

hooks:
	git config core.hooksPath .githooks

publish-release:
	PYTHON="$(PYTHON)" VERSION="$(VERSION)" RUST_RELEASE_OUTPUT="$(RUST_RELEASE_OUTPUT)" bash scripts/publish-release.sh $(PUBLISH_ARGS)

check-clean:
	@git diff-index --quiet HEAD -- || (echo "error: dirty working tree (commit or stash first)"; exit 1)

ship-minor ship-patch: check-clean gate
	sh scripts/ship.sh push $(subst ship-,,$@)

ship-dev: check-clean gate
	@set -e; \
	version='$(VERSION)'; tag=v$$(printf '%s' "$$version" | cut -d+ -f1); \
	case "$$tag" in *-dev.*) ;; *) echo 'HEAD is already a stable release'; exit 1;; esac; \
	sh scripts/ship.sh push "$$tag"
