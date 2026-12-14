# ap-host

From `rustlibs/`, build the dynamic libraries and run the probe against their output directory on Linux, macOS, or Windows.

```sh
cargo build -p ap_pm -p ap_db -p ap_secrets -p ap_harness_agy -p ap_codemode
cargo run -q -p ap-host -- target/debug
```

```text
libap_pm abi_major=1
libap_db abi_major=1
libap_secrets abi_major=1
libap_harness_agy abi_major=1
libap_codemode abi_major=1
```

A failed probe prints `abi_major=-` and the error. The probe checks all five libraries before exiting with a nonzero status if any check failed.

## Verify installed libraries

Run `ap-host verify-installed [release-root]` to check every target pin in
`release-manifest.json`. With no root argument, the host checks next to its
resolved executable and in the parent directory. Libraries use the Go release
layout `agentpack-libs/<name>/<version>/<library>`. The host checks a regular
file's SHA-256 before opening it, then checks the ABI record and required
symbols. Missing or invalid manifests fail verification. Entries for other
versions and unlisted libraries do not enter the loader.

Run `ap-host verify-upgrade <agentpack-home>` to check the active `libs.lock`
entries against `agentpack-libs/<name>/<version>/<sha256>/<library>`. It reads
legacy PM pins and the per-library `pins` map. This command checks the lock
independently of the product manifest. Verification does not activate or
rewrite pins. Keep the installation directories immutable while loading.

`serde_json` and `sha2` are host dependencies only. The leaf library rules
continue to apply independently. The Go launcher remains the shipping host.

## Serve a standalone UI build locally

From the repository root, build `ui/dist` with `bun run build` in `ui/` and run:

```sh
cd rustlibs
AGENTPACK_UI=../ui/dist cargo run -q -p ap-host -- serve-ui
```

Open the printed loopback URL. To choose the port, pass an explicit loopback
address such as `serve-ui 127.0.0.1:8080`. Without an override, the host selects
`ui/<digest>/` via `ui.current` next to the executable or in its parent. Without a
pointer, it uses an unambiguous single build. An invalid override or an absent
build shows the placeholder. Restart the preview to pick up a newly activated
build. Use immutable bundle directories while the preview is running.

The preview serves GET and HEAD, SPA routes, compressed siblings, cache headers,
and the selected build's `/api/config`. `tiny_http` is a host-only dependency.
This listener is for local static verification. Gateway RPC, session and worker
lifecycle, ACP, authentication, mesh and replication, package mutation, hooks,
diagnostics, and library-operation orchestration still use the Go host. Byte
ranges and the broader gateway HTTP middleware are outside this preview. The
five-target product build and release smokes still use the Go shipping entrypoint.

Linux amd64, Rust 1.99.1, clean offline debug build in a fresh target directory:
0.58 s for the original probe, 2.26 s with pin verification, and 2.60 s with
the static server. Warm `cargo check -p ap-host` was 0.02 s. On the staged
Vite bundle, 50 sequential loopback `/api/config` requests took 7.3 ms total
in one smoke run.
