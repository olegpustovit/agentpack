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
