GO ?= go
GOFMT ?= gofmt
GORELEASER ?= goreleaser
INSTALL_DIR ?= $(HOME)/.local/bin
BINARY := ap
BUILD_DIR := bin
RELEASE_BIN := $(BUILD_DIR)/$(BINARY)
RELEASE_BRANCH ?= dev
export CGO_ENABLED := 0
VERSION := $(shell sh scripts/build-version.sh)

.PHONY: help all build libs release install uninstall minor patch ship-minor ship-patch ship-dev _ship check-clean fmt fmt-check lint test race ci hooks release-check ui-install ui-lint ui-typecheck ui-test ui-build ui-bundle ui-stage ui-e2e artifact dev-deploy local-release public-smoke

.PHONY: deadcode host-smoke ci-full db-qualification rust-release

.DEFAULT_GOAL := help

help:
	@echo "Local build / install:"
	@echo "  all, release    build an optimized agentpack binary"
	@echo "  build           build agentpack"
	@echo "  rust-release    build a Go-free candidate with RUST_RELEASE_ARGS"
	@echo "  install         release, then copy binary to INSTALL_DIR ($(INSTALL_DIR))"
	@echo "  uninstall       remove binary from INSTALL_DIR"
	@echo "  dev-deploy      install here, deploy to oracle-vm, then schedule the local gateway restart"
	@echo "  local-release   build every platform locally here and install on HOSTS=\"host ...\""
	@echo ""
	@echo "Quality gates (local; CI only builds releases):"
	@echo "  fmt             format all Go files"
	@echo "  lint            run go vet"
	@echo "  test            run the full Go test suite"
	@echo "  race            run tests with the race detector"
	@echo "  host-smoke      check state exchange, gateway auth and lifecycle"
	@echo "  ci              fmt-check + vet + host-smoke + build"
	@echo "  ci-full         fmt-check + vet + test + race + build + deadcode"
	@echo "  release-check   build and verify a snapshot (requires five pinned PM assets)"
	@echo "  db-qualification  compare native and Go state backends"
	@echo "  hooks           install tracked git hooks"
	@echo ""
	@echo "Gateway UI (Bun; not part of build, test or ci):"
	@echo "  ui-bundle       build versioned UI assets in UI_BUNDLE_DIR, without building the host"
	@echo "  ui-stage        build ui/ and publish it to internal/gateway/webdist"
	@echo "  artifact        ui-stage, build, then smoke-test the gateway"
	@echo ""
	@echo "Release — GoReleaser publishes archives, checksums, GitHub release, and Homebrew cask:"
	@echo "  minor / patch   bump the embedded semantic version"
	@echo "  ship-minor      bump minor, commit, tag, push $(RELEASE_BRANCH) + tag"
	@echo "  ship-patch      bump patch, commit, tag, push $(RELEASE_BRANCH) + tag"
	@echo "  ship-dev        tag and push the current clean development build"
	@echo "Env: RELEASE_BRANCH=$(RELEASE_BRANCH) INSTALL_DIR=$(INSTALL_DIR) GO=$(GO) GORELEASER=$(GORELEASER)"

all: release

build:
	@if [ ! -f internal/gateway/webdist/index.html ]; then echo "warning: gateway UI is the placeholder; run make ui-stage first" >&2; fi
	$(GO) build -o "$(RELEASE_BIN)" ./cmd/agentpack

release:
	$(GO) build -trimpath -ldflags "-s -w -X github.com/olegpustovit/agentpack/internal/cli.Version=$(VERSION)" -o "$(RELEASE_BIN)" ./cmd/agentpack

fmt:
	$(GOFMT) -w $$(find . -name '*.go' -not -path './vendor/*')

fmt-check:
	@test -z "$$($(GOFMT) -l $$(find . -name '*.go' -not -path './vendor/*'))" || { $(GOFMT) -l $$(find . -name '*.go' -not -path './vendor/*'); exit 1; }

lint:
	$(GO) vet ./...

test:
	GO="$(GO)" ./scripts/run-with-pm.sh $(GO) test ./...

# internal/gateway runs serially and needs ~35 min under -race, past the default 10 min timeout; it is the long
# pole, so two packages at a time costs little and keeps race-slowed packages from starving each other's
# wall-clock bounds. shortcut: drop both flags once internal/gateway runs its tests in parallel.
race:
	CGO_ENABLED=1 GO="$(GO)" ./scripts/run-with-pm.sh $(GO) test -race -p 2 -timeout 60m ./...

deadcode:
	@findings=$$($(GO) run golang.org/x/tools/cmd/deadcode@v0.53.0 -filter '/internal/(harness(/.*)?|network|gateway(/.*)?|session|cache)$$' ./cmd/...) || exit $$?; \
	printf '%s\n' "$$findings"; \
	case "$$findings" in *internal/harness/*|*internal/gateway/*|*internal/network/*|*internal/cache/*|*internal/session/*) exit 1;; esac

host-smoke:
	GO="$(GO)" ./scripts/check-host-smoke.sh

ci: fmt-check lint host-smoke build

ci-full: fmt-check lint test race build deadcode

release-check:
	@test -f "$${AGENTPACK_RELEASE_PM_ASSETS:-.release-assets/pm-input}/release-manifest.json" || { echo 'Missing pinned PM assets. See the Local release snapshot section of docs/src/getting-started/installation.md.' >&2; exit 1; }
	$(GORELEASER) check
	$(GORELEASER) release --snapshot --clean --skip=publish
	AGENTPACK_RELEASE_DIST="$(CURDIR)/dist" $(GO) test ./integration -run '^TestRelease(BinaryDependencies|UISourceMaps)$$'

hooks:
	git config core.hooksPath .githooks
	@echo "git hooks installed (core.hooksPath -> .githooks)"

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

ifdef AGENTPACK_RELEASE_UI_ROOT
ui-stage:
	python3 scripts/release-native.py ui-stage "$$AGENTPACK_RELEASE_UI_ROOT" "$$AGENTPACK_RELEASE_UI_MAPS" "$$AGENTPACK_RELEASE_UI_SHA256" "$$AGENTPACK_RELEASE_UI_MAPS_SHA256" $(if $(filter 1,$(AGENTPACK_EXTERNAL_UI)),--external-only)
else
ui-stage: ui-build
	cd ui && bun scripts/stage.ts
endif

ui-e2e: ui-build
	$(GO) test -c -o .build/telemetry-e2e ./internal/gateway
	cd ui && AGENTPACK_TELEMETRY_TEST_BINARY="$(CURDIR)/.build/telemetry-e2e" bun run e2e

artifact: ui-stage build
	./scripts/ui-smoke.sh

# Keep an existing `agentpack` entry point on the same build, as the release installer does.
install: release
	mkdir -p "$(INSTALL_DIR)"
	@set -e; \
	 for target in "$(BINARY)" agentpack; do \
	   dest="$(INSTALL_DIR)/$$target"; \
	   if [ "$$target" = agentpack ] && { [ ! -f "$$dest" ] || [ -L "$$dest" ]; }; then continue; fi; \
	   tmp=$$(mktemp "$(INSTALL_DIR)/.$$target.XXXXXX"); \
	   cp "$(RELEASE_BIN)" "$$tmp"; chmod 755 "$$tmp"; mv -f "$$tmp" "$$dest"; \
	   echo "Installed $$dest"; \
	 done

dev-deploy:
	$(MAKE) ui-stage
	./scripts/local-release.sh --check-cutover-only oracle-vm $(HOSTS)
	$(MAKE) install
	"$(INSTALL_DIR)/$(BINARY)" deploy
	ssh -o BatchMode=yes oracle-vm "sh -c 'set -e; cd ~/.local/bin; for t in ap agentpack; do [ \$$t = agentpack ] && [ ! -f agentpack ] && continue; cp ~/.local/lib/agentpack/agentpack .\$$t.new; mv -f .\$$t.new \$$t; done; ./ap --version'"
	"$(INSTALL_DIR)/$(BINARY)" gateway restart
	$(MAKE) public-smoke

local-release:
	./scripts/local-release.sh $(HOSTS)
	$(MAKE) public-smoke

# ap gateway status only sees the local gateway; this catches a public gateway taken off :7420.
public-smoke:
	curl --fail --silent --show-error --max-time 20 https://agentpack.microapps.space/api/status | grep -q claimed

uninstall:
	rm -f "$(INSTALL_DIR)/$(BINARY)"

minor:
	@$(MAKE) _bump PART=minor

patch:
	@$(MAKE) _bump PART=patch

_bump:
	@old=$$(sed -n 's/^var Version = "\([^"]*\)"/\1/p' internal/cli/run.go); \
	new=$$(printf '%s\n' "$$old" | awk -v part="$(PART)" 'BEGIN { FS=OFS="." } { if (part=="minor") { $$2++; $$3=0 } else { $$3++ } print }'); \
	for file in internal/cli/run.go integration/cli_test.go integration/installer_test.go README.md scripts/agentpack-installer.sh scripts/agentpack-installer.ps1; do \
		sed "s/$$(printf '%s' "$$old" | sed 's/\./\\./g')/$$new/g" "$$file" > "$$file.tmp"; \
		mv "$$file.tmp" "$$file"; \
	done
	@chmod +x scripts/agentpack-installer.sh
	@$(GOFMT) -w internal/cli/run.go
	@echo "version -> $$(sed -n 's/^var Version = "\([^"]*\)"/\1/p' internal/cli/run.go)"

check-clean:
	@git diff-index --quiet HEAD -- || (echo "error: dirty working tree (commit or stash first)"; exit 1)

ship-minor: check-clean
	@$(MAKE) _bump PART=minor
	@$(MAKE) _ship

ship-patch: check-clean
	@$(MAKE) _bump PART=patch
	@$(MAKE) _ship

ship-dev: check-clean
	@set -e; \
	version='$(VERSION)'; tag=v$${version%%+*}; \
	case "$$tag" in *-dev.*) ;; *) echo "HEAD is already a stable release"; exit 1;; esac; \
	$(GO) test ./...; \
	git tag -a "$$tag" -m "$$tag"; \
	git push origin "refs/tags/$$tag"

_ship:
	@set -e; \
	v=$$(sed -n 's/^var Version = "\([^"]*\)"/\1/p' internal/cli/run.go); \
	$(GO) test ./...; \
	git add internal/cli/run.go integration/cli_test.go integration/installer_test.go README.md scripts/agentpack-installer.sh scripts/agentpack-installer.ps1; \
	git commit -m "chore(release): v$$v"; \
	git tag -a "v$$v" -m "v$$v"; \
	git push --atomic origin "$(RELEASE_BRANCH)" "v$$v"; \
	echo "Pushed v$$v — GoReleaser CI will publish binaries, checksums, the Homebrew cask, and the GitHub release."

db-qualification:
	GO="$(GO)" ./scripts/check-db-backends.sh

# Build all shared libraries. The test targets provision PM on demand.
libs:
	PATH="$(HOME)/.rustup/toolchains/1.99.1-x86_64-unknown-linux-gnu/bin:$(PATH)" cargo build --manifest-path rustlibs/Cargo.toml --release

# The candidate lane consumes independent library releases and a pinned standalone UI.
rust-release:
	python3 scripts/rust-release.py build --version "$(VERSION)" $(RUST_RELEASE_ARGS)
