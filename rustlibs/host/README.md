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
