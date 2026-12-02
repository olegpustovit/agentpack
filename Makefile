GO ?= go
GOFMT ?= gofmt
GORELEASER ?= goreleaser
INSTALL_DIR ?= $(HOME)/.local/bin
BINARY := ap
BUILD_DIR := bin
RELEASE_BIN := $(BUILD_DIR)/$(BINARY)
RELEASE_BRANCH ?= dev
export CGO_ENABLED := 1
CRSQLITE_GOOS := $(shell $(GO) env GOOS)
CRSQLITE_GOARCH := $(shell $(GO) env GOARCH)
VERSION := $(shell sh scripts/build-version.sh)

.PHONY: help all build release install uninstall minor patch ship-minor ship-patch ship-dev _ship check-clean fmt fmt-check lint test race ci hooks release-check ui-install ui-lint ui-typecheck ui-test ui-build ui-stage ui-e2e artifact dev-deploy local-release

.PHONY: crsqlite crsqlite-build deadcode

.DEFAULT_GOAL := help

help:
	@echo "Local build / install:"
	@echo "  all, release    build an optimized agentpack binary"
	@echo "  build           build agentpack"
	@echo "  crsqlite        download and verify the pinned host static library"
	@echo "  crsqlite-build  rebuild it (pinned Rust/Zig and libclang required)"
	@echo "  install         release, then copy binary to INSTALL_DIR ($(INSTALL_DIR))"
	@echo "  uninstall       remove binary from INSTALL_DIR"
	@echo "  dev-deploy      ui-stage + install and restart the gateway here, deploy the checkout to oracle-vm and install its CLI there"
	@echo "  local-release   build every platform locally (macOS on a Mac over SSH) and install on HOSTS=\"host ...\""
	@echo ""
	@echo "Quality gates (local; CI only builds releases):"
	@echo "  fmt             format all Go files"
	@echo "  lint            run go vet"
	@echo "  test            run the full Go test suite"
	@echo "  race            run tests with the race detector"
	@echo "  ci              fmt-check + vet + test + race + build + deadcode"
	@echo "  release-check   validate and snapshot-build GoReleaser artifacts"
	@echo "  hooks           install tracked git hooks"
	@echo ""
	@echo "Gateway UI (Bun; not part of build, test or ci):"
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

build: crsqlite
	@if [ ! -f internal/gateway/webdist/index.html ]; then echo "warning: gateway UI is the placeholder; run make ui-stage first" >&2; fi
	$(GO) build -o "$(RELEASE_BIN)" ./cmd/agentpack

release: crsqlite
	CGO_ENABLED=1 $(GO) build -trimpath -ldflags "-s -w -X github.com/olegpustovit/agentpack/internal/cli.Version=$(VERSION)" -o "$(RELEASE_BIN)" ./cmd/agentpack

crsqlite:
	./scripts/fetch-crsqlite.sh "$(CRSQLITE_GOOS)" "$(CRSQLITE_GOARCH)"

crsqlite-build:
	./scripts/build-crsqlite.sh "$(CRSQLITE_GOOS)" "$(CRSQLITE_GOARCH)"

fmt:
	$(GOFMT) -w $$(find . -name '*.go' -not -path './vendor/*')

fmt-check:
	@test -z "$$($(GOFMT) -l $$(find . -name '*.go' -not -path './vendor/*'))" || { $(GOFMT) -l $$(find . -name '*.go' -not -path './vendor/*'); exit 1; }

lint: crsqlite
	$(GO) vet ./...

test: crsqlite
	$(GO) test ./...

race: crsqlite
	$(GO) test -race ./...

deadcode: crsqlite
	@findings=$$($(GO) run golang.org/x/tools/cmd/deadcode@v0.53.0 -filter '/internal/(harness(/.*)?|network|gateway(/.*)?|session|cache)$$' ./cmd/...) || exit $$?; \
	printf '%s\n' "$$findings"; \
	case "$$findings" in *internal/harness/*|*internal/gateway/*|*internal/network/*|*internal/cache/*|*internal/session/*) exit 1;; esac

ci: fmt-check lint test race build deadcode

release-check:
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

ui-stage: ui-build
	cd ui && bun scripts/stage.ts

ui-e2e: ui-build crsqlite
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
	"$(INSTALL_DIR)/$(BINARY)" gateway stop
	"$(INSTALL_DIR)/$(BINARY)" gateway start
	"$(INSTALL_DIR)/$(BINARY)" deploy
	ssh -o BatchMode=yes oracle-vm "sh -c 'set -e; cd ~/.local/bin; for t in ap agentpack; do [ \$$t = agentpack ] && [ ! -f agentpack ] && continue; cp ~/.local/lib/agentpack/agentpack .\$$t.new; mv -f .\$$t.new \$$t; done; ./ap --version'"

local-release:
	./scripts/local-release.sh $(HOSTS)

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
	git push origin "$(RELEASE_BRANCH)"; \
	git push origin "v$$v"; \
	echo "Pushed v$$v — GoReleaser CI will publish binaries, checksums, the Homebrew cask, and the GitHub release."
