# Home-workspace startup performance

Run Go benchmark commands in the historical checkouts cited with the results.
The current release measures the Rust startup budgets in the
[host snapshot](native-release-qualification.md#staged-cutover-gate).

## Phase 7 Linux ARM64 reference (2026-12-18)

The Linux ARM64 Colima VM (glibc 2.39) ran five alternating pairs of the Go
host benchmarks with 40 iterations per sample and a 32 MiB history fixture.
The baseline was `147a3f49` and the Phase 7 build was `032465d7`. Both used the
checksum-verified Linux ARM64 PM `v0.1.3` and Codex `v0.1.2` release libraries.
All three required Phase 7 medians met the AGENTS.md startup budgets.

| Benchmark | Before median (ms) | Phase 7 median (ms) | Budget (ms) |
| --- | ---: | ---: | ---: |
| `BenchmarkMaterializationHome` | 0.551 | 0.665 | <1 |
| `BenchmarkCodexSetup/cold` | 6.929 | 8.419 | <20 |
| `BenchmarkCodexSetup/warm` | 0.321 | 0.298 | <1 |
| `BenchmarkCodexSetup/warm-packages` | 9.940 | 10.150 | — |

| Benchmark | Baseline samples (ns/op) | Phase 7 samples (ns/op) |
| --- | --- | --- |
| MaterializationHome | 821381, 531046, 622790, 522998, 551085 | 556365, 501517, 711734, 664729, 744101 |
| CodexSetup/cold | 10202959, 6929238, 8353248, 6702265, 6781332 | 8419075, 9626789, 8025943, 6664215, 8448276 |
| CodexSetup/warm | 352883, 343148, 306244, 321131, 289416 | 287350, 405055, 297535, 328899, 289463 |
| CodexSetup/warm-packages | 10235020, 9496255, 10249402, 9940226, 9766138 | 10150355, 10293795, 10181449, 9845188, 10096898 |

Use the benchmark command in the Darwin section below. Cross-build each test
binary with Go 1.27.3 and `GOOS=linux GOARCH=arm64 CGO_ENABLED=0`, then run in
Colima with the libraries, test binaries and isolated test directories under
`/dev/shm`. Both lanes used `GOMAXPROCS=2` and `-test.cpu=2`.

### With the PM 0.1.6 cutover

Five more alternating pairs compared the same `147a3f49` baseline with
`97ba4740`, the Go host after retiring the Go tree digest. The baseline
used PM `v0.1.3`, the cutover used published PM `v0.1.6`, and both used the
same Codex `v0.1.2` asset. The cutover PM library matched the manifest SHA-256
`c80050f02a78664215159eeaf648921870f6c0233b5ab783c61f926b61714e8c`.
All three cutover medians passed their budgets.

| Benchmark | Before median (ms) | Cutover median (ms) | Budget (ms) |
| --- | ---: | ---: | ---: |
| `BenchmarkMaterializationHome` | 0.450 | 0.443 | <1 |
| `BenchmarkCodexSetup/cold` | 7.864 | 5.233 | <20 |
| `BenchmarkCodexSetup/warm` | 0.280 | 0.264 | <1 |
| `BenchmarkCodexSetup/warm-packages` | 8.168 | 8.296 | — |

| Benchmark | Baseline samples (ns/op) | Cutover samples (ns/op) |
| --- | --- | --- |
| MaterializationHome | 912044, 434192, 444829, 469668, 449828 | 567596, 461412, 402422, 442620, 406421 |
| CodexSetup/cold | 10282301, 7864289, 4636632, 5271598, 27961742 | 7767375, 6049091, 5233190, 5040496, 4079737 |
| CodexSetup/warm | 331680, 280006, 280148, 296118, 263583 | 281396, 256524, 264183, 276796, 259947 |
| CodexSetup/warm-packages | 8395623, 8234370, 7974261, 8157431, 8167859 | 8218985, 8201538, 8837742, 8433267, 8295784 |

### With PM 0.1.8 staging

Five alternating pairs on the same Colima Linux ARM64 reference compared
`147a3f49` with `e4cacde4`, the PM 0.1.8 release revision. Both lanes
used the same Codex 0.1.2 library, the 32 MiB history fixture, tmpfs and
40 iterations per sample. The candidate Linux ARM64 library matched the
published SHA-256
`4e7ff9b7a6dc3967cec0c1948d5cc5117f7eb6914b120124e4bc15d6cb5832a8`.

| Benchmark | Before median (ms) | PM 0.1.8 median (ms) | Budget (ms) |
| --- | ---: | ---: | ---: |
| `BenchmarkMaterializationHome` | 0.507 | 0.491 | <1 |
| `BenchmarkCodexSetup/cold` | 5.230 | 5.624 | <20 |
| `BenchmarkCodexSetup/warm` | 0.287 | 0.275 | <1 |
| `BenchmarkCodexSetup/warm-packages` | 8.480 | 9.353 | — |

| Benchmark | Before samples (ns/op) | PM 0.1.8 samples (ns/op) |
| --- | --- | --- |
| MaterializationHome | 648672, 458554, 506958, 529739, 449963 | 491709, 517649, 402818, 491405, 445948 |
| CodexSetup/cold | 7144587, 5033295, 5229682, 5353381, 4907542 | 5623709, 5368266, 5823374, 5475456, 5759007 |
| CodexSetup/warm | 395008, 287080, 311978, 265405, 282501 | 250594, 271156, 276919, 274619, 288055 |
| CodexSetup/warm-packages | 8479727, 8034102, 7990325, 9151265, 9170994 | 9352595, 7934581, 9196174, 9799980, 9738008 |

### With PM 0.1.9 linked inventory

Five alternating pairs compared release revisions `e4cacde4` and `52d7cdbe`
on the same Linux ARM64 reference. Both used the same Codex 0.1.2 library,
the 32 MiB history fixture, tmpfs, and 40 iterations per sample. The candidate
Linux ARM64 PM library matched the published SHA-256
`534467bbe62831af36dc6ef86dcc632ee088484dfe185c97e5c22cc34ed0a5f9`.

| Benchmark | PM 0.1.8 median (ms) | PM 0.1.9 median (ms) | Budget (ms) |
| --- | ---: | ---: | ---: |
| `BenchmarkMaterializationHome` | 0.484 | 0.446 | <1 |
| `BenchmarkCodexSetup/cold` | 5.828 | 5.019 | <20 |
| `BenchmarkCodexSetup/warm` | 0.313 | 0.286 | <1 |

| Benchmark | PM 0.1.8 samples (ns/op) | PM 0.1.9 samples (ns/op) |
| --- | --- | --- |
| MaterializationHome | 745030, 485642, 483824, 478259, 453629 | 418019, 424201, 445886, 474014, 453138 |
| CodexSetup/cold | 6404063, 5828309, 5383562, 5991821, 5789014 | 5785401, 5405596, 5018900, 4628948, 4680472 |
| CodexSetup/warm | 464266, 274918, 411677, 266941, 313092 | 265418, 276706, 314275, 296185, 286325 |


### With PM 0.1.11 and the Go fallback removed

Five alternating pairs compared the PM 0.1.10 release build at `6328f9a0`
with the Go cutover at `5d48e58c` on Linux ARM64 Colima (glibc 2.39).
Both used the 32 MiB history fixture, tmpfs, Codex 0.1.2, and 40 iterations
per sample. The cutover PM asset matched the published Linux ARM64 file
with SHA-256 `82c580c0ea845327f6a92c7b196025be31936e20121b844d113a5f7092bed3ce`.

| Benchmark | PM 0.1.10 median (ms) | Cutover median (ms) | Budget (ms) |
| --- | ---: | ---: | ---: |
| `BenchmarkMaterializationHome` | 0.583 | 0.532 | <1 |
| `BenchmarkCodexSetup/cold` | 8.043 | 7.841 | <20 |
| `BenchmarkCodexSetup/warm` | 0.349 | 0.313 | <1 |

| Benchmark | PM 0.1.10 samples (ns/op) | Cutover samples (ns/op) |
| --- | --- | --- |
| MaterializationHome | 1485341, 804990, 560889, 582738, 507992 | 801079, 642657, 515038, 532017, 503409 |
| CodexSetup/cold | 13401016, 8042800, 8295807, 7527367, 6654288 | 15727429, 9716250, 7840760, 7238669, 7115201 |
| CodexSetup/warm | 1670214, 335955, 414906, 334905, 348584 | 382718, 381667, 313440, 291119, 264114 |

## Phase 7 strict-launch preflight (2026-12-18)

Five alternating pairs compared `147a3f49` and `d028ae93` on the shared Apple
M1 Mac mini with Go 1.27.3, the 32 MiB history fixture, published PM `v0.1.3`
and Codex `v0.1.2`. Each sample ran 40 iterations with `GOMAXPROCS=2` and
`-test.cpu=2` in a scratch directory on the local filesystem.

| Benchmark | Before median (ms) | After median (ms) |
| --- | ---: | ---: |
| `BenchmarkMaterializationHome` | 1.080 | 0.923 |
| `BenchmarkCodexSetup/cold` | 75.215 | 56.995 |
| `BenchmarkCodexSetup/warm` | 0.968 | 0.865 |
| `BenchmarkCodexSetup/warm-packages` | 24.478 | 27.663 |

The observed cold samples ranged from 55 to 98 ms across both builds, and
the warm-package samples ranged from 23 to 57 ms. The local measurements
compare the usual Go setup paths. The strict-launch regression separately
checks that preflight can reuse the held definition lock. The published
Linux ARM64 budgets use the reference VM and tmpfs.

Build each revision with `CGO_ENABLED=0 go test -c -o sync.test ./internal/sync`.
Point `AGENTPACK_LIB_PM` and `AGENTPACK_LIB_HARNESS_CODEX` at the named Darwin
arm64 release libraries. With an isolated `HOME`, `AGENTPACK_HOME` and
`TMPDIR`, run each binary as follows, alternating the order of the pairs.

```sh
GOMAXPROCS=2 ./sync.test -test.run='^$' -test.cpu=2 -test.benchtime=40x \
  -test.bench='^BenchmarkMaterializationHome$|^BenchmarkCodexSetup$'
```

## WP04 Go baseline check (2026-12-17)

Five runs of 40 iterations on the same Linux ARM64 Colima VM used the Go
setup benchmarks, matching release PM and Codex libraries, and a tmpfs
working directory. Use the build and run commands in the next section.

| Benchmark | Samples (ns/op) | Median (ms) | Budget (ms) |
| --- | --- | ---: | ---: |
| MaterializationHome | 532332, 497292, 494807, 501311, 490225 | 0.497 | 1 |
| CodexSetup/cold | 5263639, 5272168, 5881236, 5946415, 6397338 | 5.881 | 20 |
| CodexSetup/warm | 281165, 358272, 267170, 256258, 248479 | 0.267 | 1 |

These runs exercise the Go launch path. The Rust Codex results below use the
same Linux ARM64 Colima reference VM.

## Rust Codex launch setup (2026-12-17)

The release host test exercised five batches of 40 iterations using a private
32 MiB history fixture on the VM's tmpfs. The cold path rebuilt the staging and
Codex home, and the warm path asserted reuse of the original leased generation.
A first run using the earlier Rust implementation in VM `/tmp` had medians
of 3.843 ms for materialization, 28.457 ms cold, and 7.968 ms warm. The new
path reuses the already verified PM handle during cold staging and compares
previously validated launch inputs before opening PM on a warm launch.

| Benchmark | Samples (ns/op) | Median (ms) | Budget (ms) |
| --- | --- | ---: | ---: |
| `BenchmarkMaterializationHome` | 242237, 202145, 192281, 122812, 105913 | 0.192 | <1 |
| `BenchmarkCodexSetup/cold` | 5263825, 4864390, 4678037, 4706106, 4707105 | 4.707 | <20 |
| `BenchmarkCodexSetup/warm` | 119471, 106704, 133573, 141819, 132471 | 0.132 | <1 |

The named-mode follow-up at `8f123251` used the same Colima VM, tmpfs, and
32 MiB fixture. All three medians remained within budget.

| Benchmark | Samples (ns/op) | Median (ms) | Budget (ms) |
| --- | --- | ---: | ---: |
| `BenchmarkMaterializationHome` | 965176, 215723, 205845, 151222, 114746 | 0.206 | <1 |
| `BenchmarkCodexSetup/cold` | 6330520, 5417859, 5945382, 6159584, 5639068 | 5.945 | <20 |
| `BenchmarkCodexSetup/warm` | 203990, 170932, 109416, 105052, 104342 | 0.109 | <1 |

The seven-harness worker build at `c42ba39d` used the same reference
setup. The worker fixture also passed on that release build, including the
shared lease on the staged Codex home.

| Benchmark | Samples (ns/op) | Median (ms) | Budget (ms) |
| --- | --- | ---: | ---: |
| `BenchmarkMaterializationHome` | 363293, 120822, 78636, 74910, 91624 | 0.092 | <1 |
| `BenchmarkCodexSetup/cold` | 5395193, 5115679, 5253631, 4908097, 5571032 | 5.254 | <20 |
| `BenchmarkCodexSetup/warm` | 127224, 109642, 102542, 139259, 104921 | 0.110 | <1 |

The command MCP staging build at `7591d028` repeated the same Linux ARM64
Colima release benchmarks with five batches of 40 iterations and 32 MiB of
history. All three medians met the setup budgets.

| Benchmark | Samples (ns/op) | Median (ms) | Budget (ms) |
| --- | --- | ---: | ---: |
| `BenchmarkMaterializationHome` | 627371, 195685, 149240, 101928, 136709 | 0.149 | <1 |
| `BenchmarkCodexSetup/cold` | 5568110, 5440583, 5007243, 4972778, 5609288 | 5.441 | <20 |
| `BenchmarkCodexSetup/warm` | 173948, 112801, 117507, 110842, 104133 | 0.113 | <1 |

The authored-selector build at `d3e8b770` repeated the same Linux ARM64 Colima
benchmarks. The prepared worker fixture also passed on this release build.

| Benchmark | Samples (ns/op) | Median (ms) | Budget (ms) |
| --- | --- | ---: | ---: |
| `BenchmarkMaterializationHome` | 2728355, 526843, 122444, 293987, 157966 | 0.294 | <1 |
| `BenchmarkCodexSetup/cold` | 7501401, 6658284, 6963502, 7163998, 5809261 | 6.964 | <20 |
| `BenchmarkCodexSetup/warm` | 226695, 108256, 181588, 113845, 109926 | 0.114 | <1 |

The merged host, top-level npm pinning, and locked npx tree changes ran on the
same Linux ARM64 Colima setup with five batches of 40 iterations and 32 MiB
of history. Medians are in milliseconds.

| Host commit | Materialization home | Codex cold | Codex warm |
| --- | ---: | ---: | ---: |
| `dd020b94` | 0.163 | 4.247 | 0.099 |
| `83258b1e` | 0.186 | 4.866 | 0.107 |
| `2d534038` | 0.161 | 4.546 | 0.103 |
| `c749f843` (packaged rules and Claude eject) | 0.232 | 5.207 | 0.109 |
| `44707319` (remote MCP across all harnesses) | 0.293 | 5.829 | 0.107 |
| `4ac0242c` (full-mode hooks and Codex home reservation) | 0.089 | 4.543 | 0.106 |
| `3cc6e48e` (legacy proxy credential import) | 0.169 | 4.449 | 0.113 |
| `928c9563` (authored commands and agents) | 0.157 | 4.162 | 0.099 |
| `5dd59419` (authored instructions and native MCP) | 0.151 | 4.917 | 0.107 |
| `e348a86a` (artifact publication merge and PM 0.1.8) | 0.110 | 4.791 | 0.109 |
| `fa8b8e85` (native package component paths) | 0.195 | 6.912 | 0.126 |
| `028fec9f` (strict launch contracts and workspace inputs) | 0.247 | 5.905 | 0.104 |
| `1ce86de0` (authored Codex hooks and PM 0.1.11) | 0.227 | 6.245 | 0.107 |
| `fe76c6aa` (integrated staging and code-mode hooks) | 0.146 | 6.011 | 0.108 |
| `de79ad99` (JSONC hooks and preflight findings) | 0.112 | 5.805 | 0.109 |
| `31bd3967` (disabled package hook sources) | 0.132 | 6.562 | 0.111 |
| WP04 packaged artifact ordering | 0.118 | 7.186 | 0.107 |
| `0ce23b57` (hook support snapshots) | 0.244 | 6.471 | 0.133 |

The `e348a86a` run used the same five batches of 40 on the Linux ARM64 Colima VM.
Its samples in ns/op were 351919, 110061, 80015, 101456, 122141 for materialization,
5282910, 4692603, 4790952, 4934122, 4592771 for cold setup, and 114878,
108445, 109040, 110912, 105633 for warm setup.

The `fa8b8e85` run used five batches of 40 with the same 32 MiB fixture.
Its samples in ns/op were 981847, 180287, 195113, 280657, 104493 for materialization,
7305175, 7083617, 6824042, 6911510, 6504946 for cold setup, and 133978,
113298, 253216, 125762, 116923 for warm setup.

The `028fec9f` run used the same Linux ARM64 Colima VM, batches and history fixture.
Its samples in ns/op were 696000, 155822, 255651, 247245, 99272 for materialization,
6798696, 5744462, 5812945, 5904509, 6103300 for cold setup, and 120016,
104095, 101812, 108036, 104016 for warm setup.

The `1ce86de0` run used the same Linux ARM64 Colima VM, five batches of 40, and
32 MiB history fixture. Its samples in ns/op were 482869, 227098, 151795, 239045, 137156
for materialization, 6364799, 6349094, 6072191, 6245271, 6026251 for cold setup,
and 113753, 107991, 107097, 103575, 106299 for warm setup.

The `fe76c6aa` release build used the same Linux ARM64 Colima VM, batches and
32 MiB history fixture. Its samples in ns/op were 337661, 122555, 155604, 146048,
82672 for materialization, 6484892, 6218833, 6010988, 5968129, 5932522 for cold
setup, and 128773, 107615, 104507, 102547, 116870 for warm setup.

The `de79ad99` release build used the same Linux ARM64 Colima VM, batches and
32 MiB history fixture. Its samples in ns/op were 205277, 117023, 112400, 82249,
81586 for materialization, 6261885, 5850746, 5681972, 5631819, 5804644 for cold
setup, and 118850, 114094, 108647, 105862, 107088 for warm setup.

The `31bd3967` release build used the same Linux ARM64 Colima VM, batches and
32 MiB history fixture. Its samples in ns/op were 401031, 176647, 131612, 113914,
99860 for materialization, 6830912, 6355804, 6167080, 6561559, 6645503 for cold
setup, and 132634, 115696, 108245, 111062, 106090 for warm setup.

The WP04 packaged artifact ordering build used the same Linux ARM64 Colima VM,
five batches of 40, and 32 MiB history fixture. The build contained the ordered
artifact planner before the cold-path rename diagnostic was added. Its samples
in ns/op were 610053, 117767, 144962, 90440, 94141 for materialization,
7993399, 7580137, 6470753, 6664774, 7185805 for cold setup, and
134345, 117849, 105125, 107128, 104641 for warm setup.

The `0ce23b57` release build used the same Linux ARM64 Colima VM, five batches
of 40, and 32 MiB history fixture. Its samples in ns/op were 818235, 257224,
243542, 143538, 223644 for materialization, 7716940, 6597504, 6471051, 6039441,
6163105 for cold setup, and 134317, 110028, 133080, 120303, 148368 for warm setup.

From `rustlibs/`, cross-build the pinned libraries and the host test binary.
Use the executable for the `ap-host` test target from Cargo's JSON output.

```sh
cargo zigbuild --locked --offline --release --target aarch64-unknown-linux-gnu -p ap_pm -p ap_harness_codex
cargo zigbuild --locked --offline --release --target aarch64-unknown-linux-gnu -p ap-host --tests --message-format=json
```

In Colima, set `AGENTPACK_RUST_PM` and `AGENTPACK_RUST_CODEX` to the matching
release shared libraries and point `AGENTPACK_BENCH_SANDBOX` at a short private
tmpfs directory such as one created by `mktemp -d /dev/shm/wXXXXXX`. Set `HOME`,
`AGENTPACK_HOME`, `AGENTPACK_STAGING_ROOT`, and all harness profile overrides
to separate directories inside it. A short `AGENTPACK_STAGING_ROOT` such as
`$AGENTPACK_BENCH_SANDBOX/s` keeps Codex's Unix control socket path within its
length limit. Run the test binary in that environment.

```sh
"$rust_host_test" --ignored --exact launch::codex::startup::benchmark_startup --nocapture --test-threads=1
```

## PM decoder and staging operations (2026-12-17)

Five alternating pairs compare `d072212a` and `12dfcad2` on the Apple M1
Mac mini’s Linux ARM64 Colima VM. Both use the 32 MiB history fixture, Go
1.27.3, the release PM and Codex libraries from the respective revisions,
and a common tmpfs `TMPDIR`. Each sample ran 40 iterations with
`GOMAXPROCS=2` and `-test.cpu=2`. Values are medians in milliseconds.

| Benchmark | Before | After | Linux budget |
| --- | ---: | ---: | ---: |
| `BenchmarkMaterializationHome` | 0.482 | 0.471 | <1 |
| `BenchmarkCodexSetup/cold` | 5.418 | 4.851 | <20 |
| `BenchmarkCodexSetup/warm` | 0.287 | 0.278 | <1 |
| `BenchmarkCodexSetup/warm-packages` | 9.385 | 9.188 | |

Build each Go test binary with `GOOS=linux GOARCH=arm64 CGO_ENABLED=0 go test -c
-o sync.test ./internal/sync`. From `rustlibs/`, build the two release libraries
with `cargo zigbuild --locked --offline --release --target
aarch64-unknown-linux-gnu -p ap_pm -p ap_harness_codex`. Run each binary in
Colima with its matching libraries. Alternate the order of the pairs.

```sh
TMPDIR="$bench_tmp" GOMAXPROCS=2 AGENTPACK_IMPL_PM=native \
  AGENTPACK_LIB_PM="$pm_library" AGENTPACK_LIB_HARNESS_CODEX="$codex_library" \
  "$bench_binary" -test.run='^$' -test.cpu=2 -test.benchtime=40x \
  -test.bench='^BenchmarkMaterializationHome$|^BenchmarkCodexSetup$'
```

The strict PM capability allocation test and the live digest allocation test
passed in the VM. The physical Linux ARM64 reference host was outside this
run. The VM's staging-tree parity tests used `/tmp` so Codex’s history fixture
and generation could share a hard link.

## Claude publication recovery and vendor normalization (2026-12-17)

Five alternating pairs of 40 iterations on the shared Apple M1 Mac mini
compare `5917124b` with the branch containing Claude publication recovery and
PM ABI 1.23. Both use Go 1.27.3, the 32 MiB history fixture, release PM
libraries and `GOMAXPROCS=2`. The macOS run used its ordinary temporary filesystem.
The Linux arm64 run used Colima on the same Mac with a tmpfs temporary directory.
Other work ran on the host. The Linux VM passed all three thresholds. The
physical Linux ARM64 reference host was outside this run.

| Benchmark | macOS before | macOS after | Linux VM before | Linux VM after | Linux budget |
| --- | ---: | ---: | ---: | ---: | ---: |
| `BenchmarkMaterializationHome` | 1.403 ms | 1.572 ms | 0.438 ms | 0.431 ms | <1 ms |
| `BenchmarkCodexSetup/cold` | 72.658 ms | 91.494 ms | 6.004 ms | 5.847 ms | <20 ms |
| `BenchmarkCodexSetup/warm` | 0.950 ms | 1.253 ms | 0.340 ms | 0.329 ms | <1 ms |
| `BenchmarkCodexSetup/warm-packages` | 29.090 ms | 51.826 ms | 11.415 ms | 11.210 ms | |

The macOS candidate exceeded all three numeric thresholds. The macOS
materialization sample ranged from 1.102 to 14.351 ms after the change. Cold
setup ranged from 59.525 to 100.888 ms after the change and from 69.085 to
128.754 ms on the baseline. The Linux VM medians reflect a different temporary
filesystem, so compare revisions within each platform.

Build PM release libraries with `cargo build --locked --offline --release -p ap_pm`
and the Go binaries with `go test -c ./internal/sync` at each revision. For this
Linux VM replay, build the test binaries with `GOOS=linux GOARCH=arm64 CGO_ENABLED=0`
and cross-build PM with `cargo zigbuild --target aarch64-unknown-linux-gnu`.
Run the matching test binary and library in each arm, with the absolute library
path in `AGENTPACK_LIB_PM`. Use the same settings for each pair.

```sh
GOMAXPROCS=2 "$bench_binary" -test.run='^$' -test.cpu=2 -test.benchtime=40x \
  -test.bench='^BenchmarkMaterializationHome$|^BenchmarkCodexSetup$'
```

## Group missing configuration inputs on Linux (2026-12-14)

Configuration fingerprinting now checks a missing parent once for groups of
at least four consecutive sibling paths, then rechecks it before returning.
If the parent appears or the recheck can no longer establish absence, the
function retries with individual lookups. The digest format and the checks
for present files, symlinks and nonregular inputs are unchanged. No absence
observation survives the call. A deterministic test creates the directory
and writes a config file between the two parent lookups.

Linux ARM64 (`oracle-vm`), five alternating pairs of 40 iterations with
`GOMAXPROCS=2` and `-test.cpu=2`. Each pair started after two consecutive
one-second readings of at least 75% idle CPU. The last pre-pair readings were
90–99%. Both Go binaries used the same pinned PM build and 32 MiB history
fixture. The baseline uses `b0e58050`, and all budgeted medians passed after
this change.

| Benchmark | Before | After | Budget |
| --- | ---: | ---: | ---: |
| `BenchmarkMaterializationHome` | 1.080 ms | 0.819 ms | <1 ms |
| `BenchmarkCodexSetup/cold` | 19.088 ms | 18.920 ms | <20 ms |
| `BenchmarkCodexSetup/warm` | 0.507 ms | 0.463 ms | <1 ms |
| `BenchmarkCodexSetup/warm-packages` | 18.366 ms | 18.543 ms | |

For the 4,000-iteration materialization CPU profiles, the host began at
96% idle. Total sampled CPU fell from 5.13 s to 3.89 s. Cumulative CPU in
`os.Lstat` fell from 1.81 s to 0.86 s, and `Inputs.materialized` fell from
1.76 s to 0.97 s. These cumulative samples overlap.

Build the two `internal/sync` test binaries with
`GOOS=linux GOARCH=arm64 CGO_ENABLED=0 go test -c ./internal/sync`. On the
reference host, alternate binaries with the same `AGENTPACK_LIB_PM` and
`TMPDIR`. Run with `GOMAXPROCS=2`, `-test.cpu=2 -test.run='^$'`,
`-test.bench='^BenchmarkMaterializationHome$|^BenchmarkCodexSetup$'`, and
`-test.benchtime=40x`. The CPU profiles use `^BenchmarkMaterializationHome$`,
`-test.benchtime=4000x`, and distinct `-test.cpuprofile` outputs. The run
reused the PM artifact and used 71 MiB of temporary ARM64 space.

## Native PM live verification on Linux (2026-12-14)

On Linux amd64 and ARM64, the warm 128-file fixture with a symlink uses zero
Rust allocations for the full PM ABI verify sequence, including opening and
closing its stateless handle. The corresponding digest allocates one 79-byte
result for the caller. Before this change, the amd64 fixture with regular
files alone allocated 264 times and 3,891 bytes for the verify call, excluding
its handle. Same-size file and link replacement both invalidate the digest,
and removing the directory produces the correct empty-tree result.

The Linux walker fills reusable directory-entry buffers and checks metadata,
link text and file contents on each call. It stores raw relative paths, sorts
them bytewise, and reconstructs file paths in one reusable buffer. The
standard-library walk remains the fallback beyond 32 directory levels and on
other platforms. Trees that exceed retained scratch capacity and paths that
require a heap-backed platform string can still allocate. The ABI test checks
the warmed fixture rather than asserting a universal bound for every tree.

On amd64, five alternating `BenchmarkTreeDigest` samples at 300 ms with
`GOMAXPROCS=2` gave 2.783 ms before and 2.669 ms after, using release libraries.
Both Linux release-target builds passed the existing glibc symbol ceiling.
The highest imports were 2.14 on amd64 and 2.17 on ARM64. No release pin or
workflow changed.

The first ARM64 startup run started with 41–42% idle CPU. Five alternating
40-iteration samples had these medians. This run does not qualify the startup
budgets under quiet-host conditions.

| Benchmark | Before | After | Budget |
| --- | ---: | ---: | ---: |
| `BenchmarkMaterializationHome` | 2.489 ms | 1.987 ms | <1 ms |
| `BenchmarkCodexSetup/cold` | 33.807 ms | 31.725 ms | <20 ms |
| `BenchmarkCodexSetup/warm` | 0.933 ms | 0.938 ms | <1 ms |
| `BenchmarkCodexSetup/warm-packages` | 33.105 ms | 30.831 ms | |

A second five-pair run used the same commands and waited for two consecutive
one-second readings of at least 75% idle CPU before each pair. The last
pre-pair readings were 89–98% idle. One candidate sample experienced a
materialization outlier at 7.583 ms. The medians were:

| Benchmark | Before | After | Budget |
| --- | ---: | ---: | ---: |
| `BenchmarkMaterializationHome` | 1.068 ms | 1.066 ms | <1 ms |
| `BenchmarkCodexSetup/cold` | 18.546 ms | 18.776 ms | <20 ms |
| `BenchmarkCodexSetup/warm` | 0.507 ms | 0.612 ms | <1 ms |
| `BenchmarkCodexSetup/warm-packages` | 18.129 ms | 18.185 ms | |

Separate 4,000-iteration materialization CPU profiles from the first run attributed
55–59% of sampled CPU cumulatively to `readInputs`, 30–34% to
`Inputs.materialized`, and 33% to `os.Lstat` across the two paths.
These profile percentages can overlap. The fixture has no packages and
never reaches PM verification. The materialization investigation therefore
points to Go harness input collection and ambient metadata fingerprinting.

Reproduce the allocation test from `rustlibs/` with
`RUST_TEST_NOCAPTURE=1 cargo t -p ap_pm warm_live_digest_rewalks_and_bounds_allocations`.
For startup, run the ARM64 `internal/sync` test binary with
`GOMAXPROCS=2 -test.cpu=2 -test.run='^$' -test.benchtime=40x` and
`-test.bench='^BenchmarkMaterializationHome$|^BenchmarkCodexSetup$'`.
Alternate absolute release libraries via `AGENTPACK_LIB_PM`. To profile,
select `^BenchmarkMaterializationHome$` at 4000x and pass `-test.cpuprofile`.

## Native PM candidate selection and live paths (2026-12-14)

Go validates tags and checks every range with its existing semver library.
The native operation finds the unique highest eligible version on unordered
feeds. Equal precedence at the maximum uses the original Go sort over the
full tag list, preserving the chosen tag when metadata or spelling differs.
Strictly descending feeds use one Go pass after parsing. The older PM library
and `AGENTPACK_IMPL_PM=go` both passed the resolver tests.

Five alternating Linux amd64 runs of `BenchmarkPickGitRef` with 1,000 tags
and a release native library gave these medians. On mixed input, native used
193,999 B, versus
152,696 B with forced Go. Both benchmark arms run the same Go parser.

| Tag order | Forced Go | Native enabled |
| --- | ---: | ---: |
| Descending | 126 µs | 110 µs |
| Mixed | 233 µs | 174 µs |

Reusing full-path buffers reduced the warm 128-file ABI digest from 393
allocations and 28,418 bytes at `a1736fa2` to 265 allocations and 3,970 bytes.
The corresponding verify call used 264 allocations and 3,891 bytes. The
record array and full-path buffers share the 128 KiB retention limit. The
walker still enumerates, opens and reads the live tree. The remaining warm
allocations largely come from advancing `ReadDir` and copying the entry names
with `DirEntry::file_name`. The public digest also owns a 79-byte result until
freed. The zero-allocation live gate is still open. Five alternating amd64
samples of `BenchmarkTreeDigest` put release library medians at 2.136 ms
before and 2.081 ms after.

Linux ARM64 (`oracle-vm`), five alternating pairs with 30 iterations per
process and `GOMAXPROCS=2`. The table compares release PM libraries at
`a1736fa2` and after both changes using the standard setup fixtures. These
fixtures cover the cached launch and startup paths. The resolver benchmark
above exercises semver selection itself.

| Benchmark | Before | After | Budget |
| --- | ---: | ---: | ---: |
| `BenchmarkMaterializationHome` | 1.076 ms | 1.098 ms | <1 ms |
| `BenchmarkCodexSetup/cold` | 18.548 ms | 18.753 ms | <20 ms |
| `BenchmarkCodexSetup/warm` | 0.619 ms | 0.476 ms | <1 ms |
| `BenchmarkCodexSetup/warm-packages` | 18.896 ms | 18.403 ms | |

Materialization exceeded its budget in both arms. To replay, build the release
PM libraries with `cargo build --locked --offline --release -p ap_pm`. Run each
benchmark from its Go test binary with `-test.run='^$'`, `GOMAXPROCS=2`, and
alternate `AGENTPACK_LIB_PM` between the libraries. Use `./internal/resolve`
with `-test.bench='^BenchmarkPickGitRef$' -test.benchtime=200ms` and alternate
native with `AGENTPACK_IMPL_PM=go`. Use `./internal/cache` with
`-test.bench='^BenchmarkTreeDigest$' -test.benchtime=300ms`. For ARM64 setup,
use `./internal/sync` with `-test.benchtime=30x -test.cpu=2` and select
`-test.bench='^BenchmarkMaterializationHome$|^BenchmarkCodexSetup$'`.

## Native PM live-digest scratch (2026-12-14)

Linux amd64, Core i9-12900K. The second ABI digest of a 128-file live tree
used a fresh handle on the same thread. Baseline `8ae0a1eb` allocated 656 times
and 91,906 bytes. Reusing the record array, relative-path arena and read buffer
on the calling thread reduced that to 393 allocations and 28,418 bytes. The
separate in-memory digest still allocates zero bytes.

A counting probe over the same directory shape attributed 258 allocations to
`DirEntry::path`, 129 to advancing `ReadDir`, and four to creating the two
iterators. It observed zero in entry metadata and opening the files. The ABI
also allocates its caller-owned digest result. A zero-allocation live digest
would need a different directory and path layer. The scratch path drops all
per-file paths after each operation, retains up to 128 KiB each for records
and relative-path bytes plus a 32 KiB read buffer, and reopens and reads every
file on each digest. The allocation test exercises a same-size mutation and
checks that the earlier digest remains valid across calls and handle closure.

Five samples per arm with alternating order. Times below are medians in ms.
The digest benchmark hashes 128 regular 4 KiB files across 128 directories.
The launch timing used release libraries, and the forced Go digest used the
same cache benchmark binary. The runs show lower allocation volume with no
throughput gain. The startup samples are local amd64 results.

| Benchmark | Before | After | Forced Go |
| --- | ---: | ---: | ---: |
| `BenchmarkTreeDigest`, debug library | 2.309 | 2.421 | 1.078 |
| `BenchmarkTreeDigest`, release library | 2.061 | 2.101 | 1.078 |
| `BenchmarkMaterializationHome` | 0.416 | 0.447 | |
| `BenchmarkCodexSetup/warm` | 0.167 | 0.146 | |
| `BenchmarkCodexSetup/cold` | 14.939 | 15.279 | |
| `BenchmarkCodexSetup/warm-packages` | 6.816 | 7.146 | |

Build both revisions with `cargo build --locked --offline -p ap_pm`, adding
`--release` for release libraries. Build `go test -c ./internal/cache` and
`go test -c ./internal/sync` once. Alternate absolute library paths through
`AGENTPACK_LIB_PM`, running each benchmark with `GOMAXPROCS=2` and
`-test.run='^$'`. Use `-test.bench='^BenchmarkTreeDigest$'` with
`-test.benchtime=300ms` for debug and `400ms` for release. Use
`-test.bench='^BenchmarkMaterializationHome$|^BenchmarkCodexSetup$'` with
`-test.benchtime=20x` for startup. Run `RUST_TEST_NOCAPTURE=1 cargo t -p ap_pm warm_live_digest_rewalks_and_bounds_allocations` for Rust allocation counts.

## Native PM Phase 1 qualification (2026-12-14)

Linux amd64 (Core i9-12900K), Cargo 1.99.1. Wall times include Cargo startup.
Run the commands from `rustlibs/`. Prime the check cache once and use a new
empty `--target-dir` for each debug build.

| Gate | Command | Median of five | Range | Budget |
| --- | --- | ---: | ---: | ---: |
| Warm check | `cargo check --locked --offline -q -p ap_pm` | 0.029 s | 0.027–0.031 s | < 1 s |
| Clean debug build | `cargo build --locked --offline -q -p ap_pm --target-dir "$fresh_target"` | 0.710 s | 0.612–0.759 s | < 10 s |

- `cargo run --locked --offline --manifest-path tools/gate/Cargo.toml -- deps`
  passed. PM uses Rust std and the in-workspace `ap_abi` and `ap_mem` crates.
- `cargo t -p ap_pm` passed. A temporary `pm_deadline_qualification` PM test
  sleeping for 30 s was stopped at 5.000 s by
  `cargo t -p ap_pm pm_deadline_qualification`. The runner reported
  `deadline exceeded` and exited 1 after 5.19 s including build and discovery.
- `warm_digest_of_cached_listing_allocates_nothing` verifies that the second
  digest over an already sorted, in-memory listing returns the same digest
  with zero Rust allocations and zero bytes allocated. The filesystem digest
  separately re-walks the live tree and allocates path records on every call.
  The zero-allocation result therefore applies only to the in-memory digest.
- In a fresh Linux test process, a pinned, content-hashed Codex package staged
  with `AGENTPACK_IMPL_PM=go`. With the override cleared and the fresh PM path
  configured, the next launch reused the verified generation and
  `/proc/self/maps` showed no PM mapping. An explicit tree digest in the same
  process then mapped that exact library, confirming the probe could detect it.
- With `AGENTPACK_LIB_PM` set to the absolute path of the freshly built
  `target/debug/libap_pm.so`, `go test -count=1` passed for
  `./internal/{native,cache,github,resolve,staging,sync,cli}`. The same command
  for the five consumer packages passed with `AGENTPACK_IMPL_PM=go`. Both runs
  covered `TestTreeDigestOfNormalizedPluginIsPinned` and sync integrity checks.

## Native PM staging snapshot (2026-12-14)

Linux amd64 (Core i9-12900K), five paired runs with the order reversed on
alternate pairs. The same test binaries loaded either the baseline PM library
from `c2041622` or the snapshot-capable library. Each package plan run used
50 iterations and 2,000 files across 200 skills. Values are medians.

| Benchmark | Before | After |
| --- | ---: | ---: |
| `BenchmarkPackageTreePlan/regular` | 21.540 ms | 18.561 ms |
| `BenchmarkPackageTreePlan/linked` | 22.670 ms | 20.049 ms |
| `BenchmarkMaterializationHome` | 0.441 ms | 0.450 ms |
| `BenchmarkCodexSetup/warm` | 0.172 ms | 0.154 ms |
| `BenchmarkCodexSetup/warm-packages` | 7.297 ms | 7.021 ms |
| `BenchmarkCodexSetup/cold`, focused rerun | 19.303 ms | 15.512 ms |

The linked fixture adds one contained symlink and uses the existing Go walk.
The snapshot matches Go's metadata digest for regular files and leaves content
hashing and publication validation in place. Warm startup reuses a generation,
and the cold fixture has no packages. The first cold run was noisy, with medians
of 14.456 ms before and 27.821 ms after. The focused cold rerun used 50 iterations
per process. The Linux ARM64 reference host was unavailable.

For a replay, build the test binaries with `go test -c ./internal/staging` and
`go test -c ./internal/sync`. Alternate `AGENTPACK_LIB_PM` between absolute paths
to the two libraries with `-test.run='^$' -test.cpu=2`. Use
`-test.bench='^BenchmarkPackageTreePlan$' -test.benchtime=50x` for staging, and
`-test.bench='^(BenchmarkMaterializationHome|BenchmarkCodexSetup)$' -test.benchtime=20x`
for startup.

Archive extraction remains streaming. A tar metadata prepass would have to
skip and replay the compressed payload or spool it before writing. Whether to
skip a descendant of a link also depends on the earlier filesystem result.
This change batches the staging snapshot and leaves those archive decisions
on the existing streaming path.

## Native PM follow-up (2026-12-14)

Five runs of 20 iterations on Linux amd64 (Core i9-12900K), using the 32 MiB
history fixture. The baseline uses the native library at `e109c8ac`. The final
revision is `19ac33c5`. All values are medians, in milliseconds.

| Benchmark | Baseline native | Final native | Final Go |
| --- | ---: | ---: | ---: |
| `BenchmarkMaterializationHome` | 0.406 | 0.398 | 0.410 |
| `BenchmarkCodexSetup/cold` | 15.813 | 9.383 | 10.103 |
| `BenchmarkCodexSetup/warm` | 0.146 | 0.146 | 0.147 |
| `BenchmarkCodexSetup/warm-packages` | 5.982 | 6.296 | 6.703 |

An intermediate run measured 7.707 ms for warm packages, so the timings vary
across batches. The cold fixture has no packages. The warm-package fixture
checks reuse of the staged generation after the timer starts. These figures
measure startup and do not isolate the cost of the new package operations.
The Linux ARM64 reference host was unavailable.

```sh
(cd rustlibs && cargo build --locked -p ap_pm)
export AGENTPACK_LIB_PM="$PWD/rustlibs/target/debug/libap_pm.so"
for pm_backend in '' go; do
  AGENTPACK_IMPL_PM="$pm_backend" go test ./internal/sync -run '^$' \
    -bench '^(BenchmarkMaterializationHome|BenchmarkCodexSetup)$' \
    -cpu=2 -benchtime=20x -count=5
done
```

## Native PM graph and archive decisions (2026-12-14)

Repeated the commands above at `f06a09b0` after the test suites finished, on
Linux amd64 (Core i9-12900K). Values are medians, in milliseconds.

| Benchmark | Previous native | Native | Go |
| --- | ---: | ---: | ---: |
| `BenchmarkMaterializationHome` | 0.398 | 0.435 | 0.430 |
| `BenchmarkCodexSetup/cold` | 9.383 | 26.170 | 36.547 |
| `BenchmarkCodexSetup/warm` | 0.146 | 0.150 | 0.155 |
| `BenchmarkCodexSetup/warm-packages` | 6.296 | 7.487 | 6.854 |

Cold medians exceeded 20 ms with both backends. Cold runs ranged from 19 to
43 ms with native PM and 13 to 77 ms with Go. The cold fixture has no packages
and cannot exercise either new decision. The warm fixtures reuse their staged
generation. Neither fixture isolates archive or graph performance. The Linux
ARM64 reference host was unavailable.

## Native PM staging classification and warm launch (2026-12-14)

Linux amd64 (Core i9-12900K), five paired runs in separate processes with the
order reversed on every other pair. Each warm run used 100 iterations and a
prebuilt sync test binary. On `1bdb76c2`, the prior 0.63 ms native penalty for
warm launches with packages did not reproduce. The medians were 6.405 ms
native and 6.630 ms with `AGENTPACK_IMPL_PM=go`. Native was slower in two of
the five pairs.

Warm launch previously passed through the native lock-check facade before
checking whether its staged generation could be reused. It now validates the
same pins in Go. A fresh Linux test process staged a pinned package with the Go
backend, enabled the native backend, then verified that warm launch reused the
generation and that `libap_pm.so` was absent from its process mappings. The
optional full content verification path still uses the configured backend.

| Benchmark | Before | After |
| --- | ---: | ---: |
| `BenchmarkMaterializationHome` | 0.390 ms | 0.380 ms |
| `BenchmarkCodexSetup/warm` | 0.151 ms | 0.145 ms |
| `BenchmarkCodexSetup/warm-packages` | 7.313 ms | 6.911 ms |
| `BenchmarkCodexSetup/cold`, focused rerun | 11.287 ms | 11.212 ms |

Warm compares `d10b86fd` to `d5a8447d`. The first cold comparison varied
substantially. The focused rerun used 50 iterations per process and compares
`d10b86fd` to `bb90c067`, which also skips loading PM for empty locks. To
reproduce, build the test binaries at each revision with `go test -c ./internal/sync`
and run them from `internal/sync` in alternating order with the same native
library and `-test.run='^$' -test.cpu=2`. Use `-test.benchtime=100x` for
warm or `-test.benchtime=50x` for the focused cold run. The Linux ARM64
reference host was unavailable.

Version candidates stay in Go. In a separate microbenchmark with 1,000 parsed
versions ordered from `1.0.999` down to `1.0.0`, the existing Go scan stopped
at the first match in 13.76 ns. Preparing an acceptance byte per candidate with
Masterminds SemVer and scanning the reused buffer took 12.926 µs before any FFI
call. When only the last candidate matched, the figures were 313.167 µs and
319.201 µs. Sending only the first accepted candidate would leave the selection
in Go and add an FFI call.

## Crew turn sandbox (2026-12-07)

Five alternating baseline (`5a8cf8b4`) and changed runs, using prebuilt test binaries,
on Linux amd64 (Core i9-12900K) with the 32 MiB history fixture. The host was
running other builds and tests. Crew uses its own launch path. These benchmarks
exercise the existing foreground setup paths, which the crew provisioning code
never calls into.

| Benchmark | Before | After |
| --- | ---: | ---: |
| `BenchmarkMaterializationHome` | 0.697 ms | 0.563 ms |
| `BenchmarkCodexSetup/cold` | 21.141 ms | 27.683 ms |
| `BenchmarkCodexSetup/warm` | 0.289 ms | 0.225 ms |
| `BenchmarkCodexSetup/warm-packages` | 12.257 ms | 11.944 ms |

Cold Codex timings were above 20 ms on both revisions on this loaded machine.
The reference Linux ARM64 measurement was unavailable.

```sh
# Run go test -c once per revision from the repo root, choosing a distinct output path.
go test -c -o /tmp/agentpack-sync-bench ./internal/sync
# Run each binary five times from internal/sync, alternating revisions.
/tmp/agentpack-sync-bench -test.run='^$' -test.bench='^(BenchmarkMaterializationHome|BenchmarkCodexSetup)$' -test.cpu=2 -test.benchtime=20x
```

## Folded project packs (2026-12-07)

Five runs per revision with the 32 MiB history fixture on Linux amd64
(Intel Core i9-12900K), against `eb343ef6`. Other builds ran during the
measurements. The setup benchmarks begin after CLI definition discovery.

| Benchmark | Before | After |
| --- | ---: | ---: |
| `BenchmarkMaterializationHome` | 0.372 ms | 0.372 ms |
| `BenchmarkCodexSetup/cold` | 10.698 ms | 10.838 ms |
| `BenchmarkCodexSetup/warm` | 0.134 ms | 0.128 ms |
| `BenchmarkCodexSetup/warm-packages` | 6.510 ms | 8.157 ms |

```sh
go test ./internal/sync -run '^$' -bench '^(BenchmarkCodexSetup|BenchmarkMaterializationHome)$' -count=5
```


A focused rerun of `warm-packages` with `-cpu=2 -benchtime=300ms -count=5`
measured 6.011 ms before and 6.221 ms after.

## Codex ACP generation lease (2026-12-04)

The ACP worker now releases the Codex home after the adapter exits. Five runs
per revision on an Apple M1 with the 32 MiB history fixture gave these local
medians against `101d5268`. Other builds ran concurrently. These measurements
do not validate the Linux ARM64 release budgets.

| Benchmark | Before | After |
| --- | ---: | ---: |
| `BenchmarkMaterializationHome` | 3.25 ms | 2.68 ms |
| `BenchmarkCodexSetup/cold` | 224.32 ms | 226.58 ms |
| `BenchmarkCodexSetup/warm` | 2.36 ms | 6.30 ms |

From `internal/sync`, run the commands below for each revision.

```sh
go test -run '^$' -bench '^BenchmarkMaterializationHome$' -cpu=2 -benchtime=50x -count=5
go test -run '^$' -bench '^BenchmarkCodexSetup$/^(cold|warm)$' -cpu=2 -benchtime=20x -count=5
```


## Antigravity overlay copy (2026-11-26)

`agy` ignores symlinks, so its launch now copies the staged bundle into
`.agents/plugins/agentpack-bundle`, and the `.agents` walk skips the
directories the copy is built in. Medians of five interleaved runs on Linux
amd64 (WSL2, Intel i9-12900K), baseline `bb942d9e`, with the 32 MiB history
fixture. The Linux ARM64 reference host was not measured.

| Benchmark | Before | After | Budget |
| --- | ---: | ---: | ---: |
| `BenchmarkMaterializationHome` | 0.754 ms | 0.746 ms | <1 ms |
| `BenchmarkCodexSetup/cold` | 8.278 ms | 8.342 ms | <20 ms |
| `BenchmarkCodexSetup/warm` | 0.138 ms | 0.136 ms | <1 ms |

Run each revision's `internal/sync` test binary from that directory with
`/mnt/` entries removed from `PATH`. With WSL's Windows directories on it,
looking up a harness that is not installed made `BenchmarkMaterializationHome`
take about 1.8 s on both revisions.

```sh
"$bench_binary" -test.run '^$' -test.bench '^BenchmarkMaterializationHome$' -test.benchtime=50x -test.cpu=2
"$bench_binary" -test.run '^$' -test.bench '^BenchmarkCodexSetup$/^(cold|warm)$' -test.benchtime=20x -test.cpu=2
```

One `agy` launch of the built binary (`AGY_PATH=/bin/true`, a path dependency
of 15.9 MiB in about 700 files), medians of five. Cold removes the staging
root, the project state and the overlay first; the package stays cached.

| Launch | Before (link) | After (copy) |
| --- | ---: | ---: |
| cold | 181 ms | 215 ms |
| warm | 16 ms | 16 ms |

## Shared Cursor sign-in and chat setup (2026-11-25)

On Linux ARM64 (`oracle-vm`), five interleaved runs with the 32 MiB history
fixture measured the setup medians below. Use the same commands and iteration
counts as in Chat permission defaults. The baseline build includes that change.

| Benchmark | Before | After | Budget |
| --- | ---: | ---: | ---: |
| `BenchmarkMaterializationHome` | 1.017 ms | 0.932 ms | <1 ms |
| `BenchmarkCodexSetup/cold` | 18.565 ms | 19.453 ms | <20 ms |
| `BenchmarkCodexSetup/warm` | 0.400 ms | 0.396 ms | <1 ms |

## Chat permission defaults (2026-11-25)

ACP workers read the shared permission defaults from the open state store
before delivering the first turn. The staging and fingerprint paths are unchanged.
Medians from five interleaved runs on Linux ARM64 (`oracle-vm`), with the
32 MiB history fixture and both temporary roots on the same filesystem:

| Benchmark | Before (`5551583e`) | After | Budget |
| --- | ---: | ---: | ---: |
| `BenchmarkMaterializationHome` | 0.989 ms | 0.980 ms | <1 ms |
| `BenchmarkCodexSetup/cold` | 19.595 ms | 19.000 ms | <20 ms |
| `BenchmarkCodexSetup/warm` | 0.470 ms | 0.451 ms | <1 ms |

An initial ten-iteration sample measured materialization at 1.049 ms after
the change. The longer runs below brought both medians under budget.

```sh
GOMAXPROCS=2 "$bench_binary" -test.run '^$' -test.bench '^BenchmarkMaterializationHome$' -test.benchtime=50x
GOMAXPROCS=2 "$bench_binary" -test.run '^$' -test.bench '^BenchmarkCodexSetup$/^(cold|warm)$' -test.benchtime=20x
```

## Chat launch options (2026-11-25)

The gateway stores explicit model and effort choices with the first prompt.
The worker applies them after the ACP handshake and before it drains the queue.
On the Linux ARM64 reference host (`oracle-vm`), all three setup benchmarks met
their budgets. These medians use the 32 MiB history fixture and five alternating
runs of ten iterations against baseline `5551583e`.

| Benchmark | Before (ms) | After (ms) | Budget (ms) |
| --- | ---: | ---: | ---: |
| `BenchmarkMaterializationHome` | 0.826 | 0.822 | <1 |
| `BenchmarkCodexSetup/cold` | 19.484 | 18.955 | <20 |
| `BenchmarkCodexSetup/warm` | 0.336 | 0.336 | <1 |

Build `internal/sync` with the pinned Linux ARM64 static library and run each
revision natively with `-test.run='^$' -test.benchtime=10x -test.cpu=2`. Use
`-test.bench='^BenchmarkMaterializationHome$'` for materialization and
`-test.bench='^BenchmarkCodexSetup$/^(cold|warm)$'` for setup.

## Agent defaults launch review (2026-11-25)

A new ACP chat reads its defaults once at creation. The worker uses the
subagent setting from the session it already has on launch and resume.

Medians of five runs on Linux amd64 (Intel Core i9-12900K), before
(`f543e8a7`) and after the change.

| Benchmark | Before (ms) | After (ms) |
| --- | ---: | ---: |
| `BenchmarkMaterializationHome` | 0.766 | 0.765 |
| `BenchmarkCodexSetup/cold` | 8.574 | 8.675 |
| `BenchmarkCodexSetup/warm` | 0.134 | 0.134 |

```sh
go test ./internal/sync -run '^$' -bench '^(BenchmarkMaterializationHome|BenchmarkCodexSetup)$' -benchtime=100ms -count=5
```

## Gateway launch review (2026-11-24)

The gateway now checks invalid worktree selections before accepting a launch and
uses a client-provided session ID to identify a terminal launch after a disconnect.
On `oracle-vm` (Linux ARM64), the medians of five alternating baseline (`9802dca4`)
and updated runs met the existing setup budgets with the 32 MiB history fixture.

| Benchmark | Before (ms) | After (ms) | Budget (ms) |
| --- | ---: | ---: | ---: |
| `BenchmarkMaterializationHome` | 0.841 | 0.866 | <1 |
| `BenchmarkCodexSetup/cold` | 18.393 | 19.195 | <20 |
| `BenchmarkCodexSetup/warm` | 0.381 | 0.380 | <1 |

Build the `internal/sync` test binary for Linux ARM64 with the pinned static
library. Run it natively with `-test.run='^$'`
`-test.bench='^Benchmark(MaterializationHome|CodexSetup)$' -test.benchtime=10x -test.cpu=2`.

## Core repair WP-D (2026-11-23)

The ARM64 budget benchmarks (`BenchmarkMaterializationHome`, `BenchmarkCodexSetup/cold`
and `/warm`) keep the 32 MiB history fixture and no packages. Separate
variants add four cached, content-hashed plugins of 2,000 files
each: `BenchmarkMaterializationHomePackages` and `BenchmarkCodexSetup/warm-packages`.

```sh
go test ./internal/sync -run '^$' -bench 'Benchmark(MaterializationHome|MaterializationHomePackages|CodexSetup)$' -count 5
```

After merging core/integrate, Linux amd64 (i9-12900K), medians of five runs on a
host running other workers (load average 22 to 24 on 20 threads):

| Benchmark | Median (ms) | Range (ms) | Budget (ms) |
| --- | ---: | ---: | ---: |
| MaterializationHome | 0.721 | 0.338 to 1.258 | <1 |
| CodexSetup/warm | 0.135 | 0.113 to 0.156 | <1 |
| CodexSetup/cold | 25.434 | 12.422 to 27.778 | <20 |
| MaterializationHomePackages | 0.820 | 0.318 to 0.844 | none |
| CodexSetup/warm-packages | 21.244 | 10.496 to 22.771 | none |

Cold runs swung by 2 times with the host load, so the cold median does not
verify the budget; it still needs a run on the ARM64 reference host. With the
package set, the warm launch's remaining cost is `cache.StatFingerprint`, the
documented metadata walk of every cached file (8,000 here). WP-D removed the
capability catalog's walk of every cached file (selectors now `Lstat` one path)
and the unread `DependencyTrees`; on the same host, the fastest package-set
warm run went from 11.6 ms to 6.7 ms before the merge.

## Warm launch with cached packages (2026-11-24)

Linux x86_64 (Intel i9-12900K, Go 1.27.3), five runs with the same 32 MiB
history fixture. `warm-packages` verifies the warm path with four cached
plugins totaling 8,000 files. The proposed package-set budget is for this
x86_64 host. ARM64 package-set measurements are pending.

| Benchmark | Median (ms) | Range (ms) | Proposed budget (ms) |
| --- | ---: | ---: | ---: |
| `BenchmarkCodexSetup/warm` | 0.141 | 0.132 to 0.176 | |
| `BenchmarkCodexSetup/warm-packages` | 6.432 | 6.346 to 7.001 | <15 |

```sh
go test ./internal/sync -run '^$' -bench '^BenchmarkCodexSetup$/^(warm|warm-packages)$' -count=5
```

## Harness staging descriptions (2026-11-24)

Linux amd64, Intel i9-12900K, Go 1.27.3, with the existing 32 MiB history
fixture. Each value is the median of five runs, alternating baseline
`7bec31b` and the refactor on the same two logical CPUs.

| Benchmark | Disk before (ms) | Disk after (ms) | tmpfs fixture before (ms) | tmpfs fixture after (ms) |
| --- | ---: | ---: | ---: | ---: |
| MaterializationHome | 0.464 | 0.458 | 0.670 | 0.769 |
| CodexSetup/warm | 0.185 | 0.173 | 0.271 | 0.251 |
| CodexSetup/cold | 43.349 | 57.381 | 5.227 | 4.681 |
| CodexSetup/warm-packages | 7.484 | 7.815 | 8.464 | 7.913 |

Other jobs were active on the host. The cold disk measurements ranged from
32 to 94 ms before and 18 to 131 ms after. One refactor run with the tmpfs
fixture averaged 504 ms per operation. The shared-host measurements leave the Linux ARM64
release budget unverified.

Build each revision with `go test -c -o /tmp/agentpack-sync.test ./internal/sync`.
Alternate the binaries five times with the command below. For the tmpfs
fixture, set `TMPDIR=/dev/shm` and use `-test.benchtime=25x`.

```sh
taskset -c 2,4 /tmp/agentpack-sync.test -test.run '^$' \
  -test.bench '^(BenchmarkMaterializationHome|BenchmarkCodexSetup)$' \
  -test.benchtime=10x -test.cpu=2
```

## Private staging and lock roots (2026-11-23)

Linux amd64, Intel i9-12900K, Go 1.27.3, 32 MiB history fixture. Medians
of five runs on a shared host.

| Benchmark | Before (ms) | After (ms) |
| --- | ---: | ---: |
| MaterializationHome | 0.316 | 0.449 |
| CodexSetup/warm | 0.123 | 0.181 |
| CodexSetup/cold | 9.128 | 16.586 |

```sh
go test ./internal/sync -run '^$' -bench 'Benchmark(MaterializationHome|CodexSetup)$' -count=5
```

After the change, individual cold runs ranged from 14.8 to 46.7 ms. These
shared-host measurements leave the Linux ARM64 release budget unverified.

## Code-mode HTTP bridge staging (2026-12-01)

Linux amd64, Intel i9-12900K, Go 1.27.3. Each value is the median of
five 250 ms runs with the existing 32 MiB history fixture. The baseline
was `b1c86450`.

| Benchmark | Before (ms) | After (ms) |
| --- | ---: | ---: |
| MaterializationHome | 119.264 | 115.324 |
| CodexSetup/warm | 0.137 | 0.129 |
| CodexSetup/cold | 14.367 | 9.247 |

```sh
go test ./internal/sync -run '^$' -bench '^BenchmarkMaterializationHome$' -benchtime=250ms -count=5
go test ./internal/sync -run '^$' -bench '^BenchmarkCodexSetup$/(cold|warm)$' -benchtime=250ms -count=5
```

MaterializationHome exceeded the reference target on this host in both
revisions. The ARM64 release budget was not measured.

## State migration release check — Linux ARM64

Measured 2026-11-15 on the deployment host (`oracle-vm`, aarch64 Neoverse-N1,
two virtual CPUs), Go 1.27.3. These are native executions of the static musl
benchmark binary, using the existing 32 MiB history fixture, five repetitions
of ten iterations. They are not QEMU timings. The host was lightly loaded.

| Benchmark | Median (ms) | Budget (ms) | Result |
| --- | ---: | ---: | --- |
| MaterializationHome | 0.663780 | <1 | Pass |
| CodexSetup/cold | 17.508913 | <20 | Pass |
| CodexSetup/warm | 0.350938 | <1 | Pass |

The original 2026-10-30 reference host's hardware was not recorded, so these
numbers certify the deployment host against the same budgets without claiming
a matched-hardware before/after comparison. Reproduction: build the
`internal/sync` test binary for Linux ARM64 with the pinned static library, then
run it natively with `-test.run='^$'
-test.bench='Benchmark(MaterializationHome|CodexSetup)$' -test.benchmem
-test.benchtime=10x -test.count=5`.

## Session-store checkpoint (2026-11-14)

Five repeats of ten iterations, using the existing 32 MiB history fixtures:

| Benchmark | Linux amd64, i9-12900K | macOS arm64, Apple M1 |
| --- | ---: | ---: |
| Materialization home | 0.332408 ms | 0.799500 ms |
| Codex verified warm setup | 0.129439 ms | 0.764996 ms |
| Codex cold setup | 6.634093 ms | 42.738621 ms |

```sh
go test ./internal/sync -run '^$' -bench '^(BenchmarkMaterializationHome|BenchmarkCodexSetup)$' -benchtime=10x -count=5
```

The command took 1.53 s on Linux and 7.01 s on the physical Mac. These are medians
of the five reported values. The latest earlier shared-Linux-host measurements
were 0.342552 ms, 0.134045 ms and 6.925838 ms respectively; those used the earlier
short-run iteration count and serve as context rather than a controlled comparison.
The Linux ARM64 reference-host gate is still unverified; macOS cold staging is not
subject to that Linux budget. No full release suite or soak ran for this checkpoint.

## Original reference measurement

Measured on Linux ARM64, Go 1.26, 2026-10-30. Each result is the median of five runs with five iterations per run. These are local setup measurements, not model requests or harness process startup.

| Benchmark | Before | After |
| --- | ---: | ---: |
| Materialization fingerprint, home with 32 MiB runtime history | 26.76 ms | 0.362 ms |
| Fingerprint allocation | 17.74 MB | 0.165 MB |
| Codex rebuild, same history fixture | 33.06 ms | 11.59 ms |
| Codex verified warm setup | 0.172 ms | 0.175 ms |

The materialization and preflight fingerprints previously recursed through entire `.claude` and `.cursor` directories. Launching from home therefore read global history and rejected Cursor's `projects/.../worker.sock` as nonregular configuration. A failed rebuild could not publish its generation, so the next launch repeated setup.

Both callers now select configuration files and authored component directories explicitly. Runtime state does not invalidate materialization. Selected configuration still uses the existing strict content fingerprint, including symlink handling and nonregular-file rejection. Cache integrity checks and launch validation are unchanged.

The fixed materialization fingerprint also completed against a real home profile in a median 38.53 ms; that profile contained about 1.7 GB under `.claude`, mostly runtime history. This read-only measurement is profile-specific and is not the synthetic budget.

Reproduce the controlled comparison on the same machine and filesystem:

```sh
go test ./internal/sync -run '^$' -bench 'Benchmark(MaterializationHome|CodexSetup)$' -benchmem -benchtime=5x -count=5
```

Optional read-only profile measurement (the benchmark writes its own state only to temporary directories):

```sh
AGENTPACK_BENCH_HOME="$HOME" go test ./internal/sync -run '^$' -bench '^BenchmarkMaterializationRealHome$' -benchmem -benchtime=5x -count=5
```

The rebuild benchmark forces staging each iteration; warm iterations assert that the verified fast path is used. The socket regression uses a real Unix listener; platforms without Unix socket support skip that test. No extra dependencies or startup fast paths were added.

## Temp-directory leak (2026-11-01)

A launch in a real project spent over 4 minutes in `preparing claude…`, 51 s of it system time. A goroutine dump put it in `RemoveOrphanedProjectDirectories`, reading markers in a `/tmp` holding about 247,000 `agentpack-<hash>` directories. Each marker named a deleted `/tmp/agentpack-registry-validate-*`: `validateSnapshot` loaded its throwaway lock through the guarded loader, and a 0.12.6 gateway validated snapshots about 25 times a second.

## Switching agents and reading the Library (2026-11-02)

Measured on Windows 11 x64 with Defender on, in this repository (11 packages, one of 4,424 files), with stubbed harness binaries. These are single runs on a warm disk, not the Linux ARM64 reference benchmarks.

| Operation | Before | After |
| --- | ---: | ---: |
| Launch after another agent's launch | 3.0-4.1 s, always a rebuild | 0.19-0.25 s |
| Launch with nothing changed | 0.17-0.20 s | 0.19-0.25 s |
| Rebuild for one harness | 3.0-4.6 s | 2.4-3.3 s |
| Library bootstrap, repeated | 11-13 s | 0.44 s |
| Library package list | 0.64 s | 0.02 s |

A launch stages one harness into a new generation and publishes it, so the next agent found its own files missing and rebuilt; alternating agents never reached the fast path. Each harness now returns to its own generation while its digest holds.

One sync hashed the largest package up to four times: resolving, the verify loop, and planning and validating each tree. Planning now compares metadata, the verify loop trusts the resolve just before it, and a launch reuses a stamp from an earlier full check. The 36 s seen in the field was spent in the resolve step; it was not reproduced here, because a warm disk hashes all packages in 0.22 s. The likely cause is a first read through a cold disk and the virus scanner, which these changes skip on launches once a stamp exists, and which parallel read-ahead shortens otherwise.

The remaining rebuild cost is writing staged files and reading them back for `.staged.json`, where the profile shows opens of just-written files waiting. Hashing while writing is the next step if rebuilds matter.

`BenchmarkCodexSetup/warm` on this Windows host moved from a median 3.1 ms to 3.6 ms over 7 runs of 20 iterations, from reading the launch state to select a generation. It was not re-measured on the reference host, whose budget is 1 ms; the added work is two stats and one small file read.

Library bootstrap called `store.Get` per agentpack, and each call re-read and re-validated the whole registry, writing temporary files per revision. Objects are named by their digest, so each is now validated once per process while its metadata holds.

Validation now leaves nothing in the temp directory, and launches run the tidying in a goroutine beside the agent. Other commands wait for it at most 200 ms.

## Slow `add`, `lock` and `sync` (2026-11-04)

An `add` sat at `agentpack: add…` for over 3 minutes. Causes found:

- The shared HTTP client had no timeout, so one stalled GitHub or npm connection hung the command. It now needs response headers within 20 s and a whole request within 3 minutes.
- When codeload failed, the Git fallback cloned the whole history. It now fetches the one pinned commit at depth 1: `tanstack/router` went from 36.4 s to 5.5 s.
- A resolve downloaded the whole repository tarball once per subpath. It now reuses the last archive within one resolve.
- One command hashed each cache entry up to four times. This is now handled by the 2026-11-02 change below (planning compares metadata, launches reuse a stamp); an in-process digest memo tried here was dropped, because an explicit `sync` must always read the bytes.
- `sync` waited for temp-directory tidying; it now waits at most 200 ms.
- Packages resolved one at a time. Each wave of the dependency queue now fetches up to six in parallel and reads their dependencies in queue order, so the lock is identical. Cold `lock` of the 11 packages: 21.5 s to 13.6 s.

Warm, on the Linux ARM64 host, with this repository's 11 packages (97 MB `impeccable` entry): `sync` 2.46 s to 1.95 s, re-`add` 5.06 s to 3.06 s, `lock` 0.17 s, launch 0.07 s. Most of what remained was rebuilding staging, which copies each hook package once per harness. A plain `sync` now keeps the published staging when the last full sync's inputs digest, the agentpack binary, the rebuild journal and every staged file's content (hashed against `.staged.json`) are all unchanged; the cache is still hashed against the lock first. Unchanged `sync`: 1.95 s to 0.41 s; re-`add` of an existing dependency: 3.06 s to 1.03 s. Benchmarks after the change (medians of five): `BenchmarkMaterializationHome` 0.39 ms, `BenchmarkCodexSetup/cold` 14.9 ms, `warm` 0.15 ms.

## Idle gateway CPU (2026-11-04)

The installed gateway used 11–16% of a core while nothing happened. A CPU profile put 85% of it in library replication: every 30 s, for each peer, it decoded and validated every registry object twice, then merged heads, acknowledged and collected garbage, even when neither side had changed. `Inventory` now decodes each object once, and an exchange that finds both inventories as the last one left them returns after reading the peer's inventory. Idle CPU with five peers: 11% to 0.85%.

## MCP connection index in the launch digest (2026-11-19)

Shared MCP logins add one read of `$AGENTPACK_HOME/mcp-credentials.json` (a few hundred bytes, written by the gateway) to the launch digest, so connecting or removing a login restages the next launch. Staging reads the same file once per rebuild. Measured on an x86_64 WSL2 host (20 threads), not the ARM64 reference host, medians of five runs of 10 iterations: `BenchmarkMaterializationHome` 0.33 ms, `BenchmarkCodexSetup/cold` 6.8 ms, `warm` 0.13 ms. All are inside the budgets. The gateway's credential loop runs every 30 s with one indexed query and rewrites the file only when its bytes change.

## Per-project MCP login picks in the launch digest (2026-11-23)

A project's pick among several logins for one server lives in `$AGENTPACK_HOME/projects/<hash>/mcp-logins.json`. The launch context digests it next to the credential index, so changing a pick restages only that project's next launch; staging reads it once per rebuild. One more small file read (usually a missing-file stat) per launch. Same x86_64 WSL2 host (20 threads), not the ARM64 reference host, medians of five runs of 10 iterations:

| Benchmark | Before | After | Budget |
| --- | ---: | ---: | ---: |
| `BenchmarkMaterializationHome` | 0.39 ms | 0.39 ms | 1 ms |
| `BenchmarkCodexSetup/cold` | 7.8 ms | 8.1 ms | 20 ms |
| `BenchmarkCodexSetup/warm` | 0.14 ms | 0.16 ms | 1 ms |

```sh
go test ./internal/sync -run '^$' -bench '^Benchmark(MaterializationHome|CodexSetup)$' -benchtime=10x -count=5
```

Project permissions for plugin MCP servers add `mcp-plugin-logins.json` to the
same fingerprint. The Linux ARM64 reference host measured these medians over
five runs of 10 iterations, using `v0.14.5-dev.185` as the baseline.

| Benchmark | Before | After | Budget |
| --- | ---: | ---: | ---: |
| `BenchmarkMaterializationHome` | 0.798 ms | 0.826 ms | 1 ms |
| `BenchmarkCodexSetup/cold` | 15.105 ms | 16.695 ms | 20 ms |
| `BenchmarkCodexSetup/warm` | 0.342 ms | 0.407 ms | 1 ms |

## ACP adapter verification stamp

The adapter stores a verification stamp beside the installed npm tree after checking its full digest and confirming that its metadata stayed stable. If an entry changes or `AGENTPACK_FULL_VERIFY=1`, the next launch hashes the bytes.

On gigacomp (Linux amd64, Intel i9-12900K), five runs at 150 ms per benchmark gave these medians.

| Benchmark | Before | After |
| --- | ---: | ---: |
| Materialization home | 0.307 ms | 0.333 ms |
| Codex setup, cold | 10.139 ms | 9.719 ms |
| Codex setup, warm | 0.125 ms | 0.137 ms |

A synthetic 64 MiB installed adapter took 40.203 ms for full verification and 0.011 ms with an existing metadata stamp. The adapter benchmark measures verification alone on a one-file fixture. The launch timings above are from the amd64 development host.

```sh
go test ./internal/sync -run '^$' -bench '^Benchmark(MaterializationHome|CodexSetup)$' -count=5 -benchtime=150ms
go test ./internal/mcp -run '^$' -bench '^BenchmarkAdapterVerification$' -count=5 -benchtime=150ms
```

The same launch checks also passed on the Linux ARM64 reference host
(`oracle-vm`). Each column is the median of five runs at 150 ms per benchmark.

| Benchmark | Before (`f6e7f4b`) | After (`7bac9db`) | Budget |
| --- | ---: | ---: | ---: |
| Materialization home | 0.668 ms | 0.649 ms | 1 ms |
| Codex setup, cold | 16.263 ms | 16.255 ms | 20 ms |
| Codex setup, warm | 0.310 ms | 0.289 ms | 1 ms |

On a Linux ARM64 toolchain, run the launch command above natively. To build
the same benchmark binary on Linux amd64, cross-compile with cgo disabled.

```sh
CGO_ENABLED=0 GOOS=linux GOARCH=arm64 go test -c -trimpath \
  -o /tmp/agentpack-launch-bench ./internal/sync
# On the reference host
/tmp/agentpack-launch-bench -test.run '^$' -test.bench '^Benchmark(MaterializationHome|CodexSetup)$' -test.count 5 -test.benchtime 150ms
```

After moving Claude's project sync into the worker, the same five-run launch
benchmarks measured 0.319 ms for materialization, 7.681 ms for cold Codex
setup, and 0.140 ms for warm Codex setup on amd64. On the ARM64 reference
host, the medians were 0.649 ms, 15.562 ms, and 0.289 ms respectively. All
three ARM64 measurements remained within budget. These figures measure
staging and generation selection. A separate smoke check confirmed that
Claude ACP 0.100.0 returns an initialize response in a temporary workspace
with no staged project configuration.

## Gateway chat shell worker

Compared the checkout with `e44312d` on Linux amd64 (Intel i9-12900K) using
the 32 MiB history fixture and five runs of ten iterations. Values are median
milliseconds per operation.

| Benchmark | Before | After |
| --- | ---: | ---: |
| Materialization home | 0.388 | 0.439 |
| Codex setup, cold | 7.763 | 7.514 |
| Codex setup, warm | 0.141 | 0.136 |

```sh
go test ./internal/sync -run '^$' -bench '^(BenchmarkMaterializationHome|BenchmarkCodexSetup)$' -benchtime=10x -count=5
```

### Launch validation without a lockfile

The benchmark command above measured medians of 0.308 → 0.336 ms for home
materialization, 7.448 → 8.455 ms for cold Codex setup, and 0.139 → 0.134 ms for
warm setup on Linux amd64 (Intel i9-12900K). These benchmarks end before
`ValidateLaunchInputs`. A separate smoke launch with `CLAUDE_CODE_PATH=/bin/true`
exited successfully from an empty folder and left both project files absent.

## One `Inputs` model and digest v2 (2026-11-23)

Launch, materialized, synced and preflight lock identities are now digests of
one `sync.Inputs`; per-harness launch inputs moved to `Harness.LaunchInputs`;
the cache metadata fingerprint adds inode and status-change time on Unix; and
package trees keep execute bits under `sha256-tree-v2`. Measured on Linux
amd64 (WSL2, 20 threads), `-count 5`, default benchtime. Before is `core/wp-n`
with only the digest v2 commit; values are median milliseconds per operation.

| Benchmark | Before | After |
| --- | ---: | ---: |
| Materialization home | 0.372 | 0.324 |
| Materialization home, packages | 0.322 | 0.328 |
| Codex setup, cold | 10.289 | 7.934 |
| Codex setup, warm | 0.138 | 0.112 |
| Codex setup, warm with packages | 6.213 | 6.052 |

The cold run is noisy on this host (one After run at 10.0 ms); no benchmark
moved beyond run-to-run spread. Not measured on the ARM64 reference host.

```sh
go test ./internal/sync -run '^$' -bench 'BenchmarkCodexSetup|BenchmarkMaterializationHome' -count 5
```

## Project Settings MCP switches (2026-11-23)

Before and after adding the project-level MCP enable switches, the Linux ARM64
reference host ran the same 32 MiB fixture benchmarks. Medians of five runs
of 10 iterations, with `v0.14.5-dev.187` as the baseline.

| Benchmark | Before | After | Budget |
| --- | ---: | ---: | ---: |
| `BenchmarkMaterializationHome` | 0.824 ms | 0.818 ms | 1 ms |
| `BenchmarkCodexSetup/cold` | 17.920 ms | 16.233 ms | 20 ms |
| `BenchmarkCodexSetup/warm` | 0.362 ms | 0.370 ms | 1 ms |

```sh
go test ./internal/sync -run '^$' -bench '^(BenchmarkMaterializationHome|BenchmarkCodexSetup)$' -benchtime=10x -count=5
```

## Atomic write consolidation (2026-11-24)

Linux amd64 (i9-12900K), five alternating runs per revision with 10 iterations
per run and the 32 MiB history fixture. The baseline was `7bec31b`.

| Benchmark | Before (ms) | After (ms) |
| --- | ---: | ---: |
| MaterializationHome | 0.536 | 0.518 |
| CodexSetup/warm | 0.201 | 0.227 |
| CodexSetup/cold | 55.137 | 57.011 |

While other builds and tests ran, ext4 cold samples ranged from 20.126 to
62.646 ms before and 20.911 to 60.265 ms after. Alternating 150 ms samples on
tmpfs yielded cold medians of 4.371 and 3.899 ms. The registry retains file and
directory syncs, and the launch path retains its existing sync behavior.

Build the binaries on the two revisions and alternate these commands five times.

```sh
go test -c -o "$bench_binary" ./internal/sync
"$bench_binary" -test.run '^$' -test.bench '^BenchmarkMaterializationHome$' -test.benchtime=10x
"$bench_binary" -test.run '^$' -test.bench '^BenchmarkCodexSetup$/^(cold|warm)$' -test.benchtime=10x
```

## Shared harness MCP projections (2026-11-24)

On Linux amd64 (Intel i9-12900K), parallel worktree builds coincided with
cold-setup ranges of 12.9–83.2 ms before and 10.3–58.0 ms after the refactor.
To reduce filesystem contention, the comparison below uses tmpfs for fixtures.
Each value is the median of five interleaved runs of 10 iterations per version,
with `7bec31b` as the baseline.

| Benchmark | Before | After |
| --- | ---: | ---: |
| `BenchmarkMaterializationHome` | 0.526 ms | 0.542 ms |
| `BenchmarkCodexSetup/cold` | 2.355 ms | 2.230 ms |
| `BenchmarkCodexSetup/warm` | 0.185 ms | 0.188 ms |

```sh
TMPDIR=/dev/shm GOMAXPROCS=4 go test ./internal/sync -run '^$' -bench '^Benchmark(MaterializationHome|CodexSetup)$' -benchtime=10x -count=5
```

## Shared generation leases (2026-11-24)

Staging and Codex share a pointer guard that protects the handoff from the
pointer read to the generation lease. Reclamation releases that guard before
checking credentials or daemons and deleting trees. Grok's durable home shares
the lease for its staged bundle.

Measured on Linux amd64 (WSL2, Intel i9-12900K) with the 32 MiB fixtures, using
`7bec31b` as the baseline. The table shows medians of five runs of ten iterations.
The baseline and changed binaries alternated using the same dedicated `TMPDIR`
on ext4. A preliminary comparison during concurrent CI measured 30.504 ms and
28.099 ms for cold setup on this host. See the
[Linux ARM64 reference check](#linux-arm64-reference-check-2026-11-24).

| Benchmark | Before | After | ARM64 budget |
| --- | ---: | ---: | ---: |
| `BenchmarkMaterializationHome` | 0.535 ms | 0.545 ms | 1 ms |
| `BenchmarkCodexSetup/cold` | 8.401 ms | 8.254 ms | 20 ms |
| `BenchmarkCodexSetup/warm` | 0.191 ms | 0.189 ms | 1 ms |
| `BenchmarkCodexSetup/warm-packages` | 7.009 ms | 7.081 ms | |

```sh
# Build the baseline and changed binaries in their respective checkouts.
go test -c -o /tmp/agentpack-sync-before ./internal/sync
go test -c -o /tmp/agentpack-sync-after ./internal/sync

# Alternate binaries for five runs each, with both using the same TMPDIR.
TMPDIR=/path/to/benchmark-tmp /tmp/agentpack-sync-before -test.run '^$' -test.bench '^(BenchmarkMaterializationHome|BenchmarkCodexSetup)$' -test.benchtime=10x
TMPDIR=/path/to/benchmark-tmp /tmp/agentpack-sync-after -test.run '^$' -test.bench '^(BenchmarkMaterializationHome|BenchmarkCodexSetup)$' -test.benchtime=10x
```

## Linux ARM64 reference check (2026-11-24)

Medians in milliseconds per operation from seven interleaved runs on
`oracle-vm`, with ten iterations per run and the 32 MiB history fixture. A
mount namespace kept both temporary roots in one private ext4 directory
under `/tmp`, so staged and durable credentials could share a hard link.

| Benchmark | Baseline (`cf98ae11`) | Before fix (`530e64ac`) | After fix | Budget |
| --- | ---: | ---: | ---: | ---: |
| `BenchmarkMaterializationHome` | 0.802 | 0.808 | 0.788 | <1 ms |
| `BenchmarkCodexSetup/cold` | 15.966 | 21.803 | 17.878 | <20 ms |
| `BenchmarkCodexSetup/warm` | 0.365 | 0.371 | 0.378 | <1 ms |

The first-parent bisect found the slowdown in merge `5303dcaf`. Within that
merge, five same-filesystem runs measured 16.684 ms at `670dc2f9` and
20.205 ms at `69131276`. The latter added fsyncs to Codex's staged OAuth
snapshots, including the rewrite during reconciliation when the existing
snapshot already matched the hard-linked credential store. Reconciliation
now keeps the matching snapshot in place. Credential writes that do occur
and generation pointer writes retain their existing durability.

Async generation reclamation could recreate a lease after teardown
unlinked it. The shared reclaimer now opens existing locks only. The fixed
binary passed ten consecutive cold runs without a teardown failure.

Build each revision with the static cross-compile command above. Alternate
the binaries on the reference host and run these commands for each sample.

```sh
"$bench_binary" -test.run '^$' -test.bench '^BenchmarkMaterializationHome$' -test.benchtime=10x
"$bench_binary" -test.run '^$' -test.bench '^BenchmarkCodexSetup$/^(cold|warm)$' -test.benchtime=10x
```

## Worker and CLI entry point refactor (2026-11-24)

Linux amd64, Intel i9-12900K, Go 1.27.3. Medians from five interleaved
runs of ten iterations per revision with the 32 MiB history fixture.
Both binaries used the same ext4 temporary directory and CPUs 2 and 4.

| Benchmark | Before (`093dbdca`, ms) | After (ms) |
| --- | ---: | ---: |
| `BenchmarkMaterializationHome` | 0.605 | 0.604 |
| `BenchmarkCodexSetup/cold` | 13.134 | 12.731 |
| `BenchmarkCodexSetup/warm` | 0.183 | 0.182 |

Build each revision with `go test -c -o "$bench_binary" ./internal/sync`.
Alternate the binaries five times with a shared `TMPDIR`.

```sh
taskset -c 2,4 "$bench_binary" -test.run '^$' -test.bench '^BenchmarkMaterializationHome$' -test.benchtime=10x -test.cpu=2
taskset -c 2,4 "$bench_binary" -test.run '^$' -test.bench '^BenchmarkCodexSetup$/^(cold|warm)$' -test.benchtime=10x -test.cpu=2
```

## Windows Codex generation selection (2026-11-24)

Linux ARM64 medians from five interleaved runs of ten iterations on `oracle-vm`
using the 32 MiB fixture and the benchmark commands above.

| Benchmark | Before (`2f7b1f55`, ms) | After (ms) | Budget (ms) |
| --- | ---: | ---: | ---: |
| `BenchmarkMaterializationHome` | 0.846 | 0.831 | <1 |
| `BenchmarkCodexSetup/cold` | 17.689 | 18.173 | <20 |
| `BenchmarkCodexSetup/warm` | 0.358 | 0.352 | <1 |

The Windows regression ran on `kyiv-win-1` with different temp roots for the
builder and launcher. The baseline Windows Codex benchmark could not report
timings because its cleanup tried to remove a lease held for the process lifetime.

## Shared secrets for agents (2026-11-26)

Linux amd64 (WSL2), Intel i9-12900K, Go 1.27.3. Medians from five interleaved
runs of ten iterations per revision with the 32 MiB history fixture, both
binaries in one ext4 temporary directory outside the user's home, CPUs 2 and 4,
`PATH=/usr/bin:/bin`. The change adds one loopback request when a session worker
starts an agent; the measured setup code is not touched.

| Benchmark | Before (`351d6440`, ms) | After (ms) | Budget (ms) |
| --- | ---: | ---: | ---: |
| `BenchmarkMaterializationHome` | 0.407 | 0.381 | <1 |
| `BenchmarkCodexSetup/cold` | 8.481 | 8.451 | <20 |
| `BenchmarkCodexSetup/warm` | 0.157 | 0.159 | <1 |

Use the commands above with `env PATH=/usr/bin:/bin`. With the host's own `PATH`,
where agent CLIs are installed, `BenchmarkMaterializationHome` measured about
1.8 s at both revisions: that is not caused by this change and is still to be
investigated.

## Staged hooks for remote shell commands (2026-12-02)

Linux amd64 (WSL2), Intel i9-12900K, Go 1.27.3. Five alternating runs
with the 32 MiB fixture on CPUs 2 and 4, using the ten-iteration commands
above with `PATH=/usr/bin:/bin`.

| Benchmark | Before (`b1c86450`, ms) | After (ms) |
| --- | ---: | ---: |
| `BenchmarkMaterializationHome` | 0.447 | 0.890 |
| `BenchmarkCodexSetup/cold` | 28.204 | 29.942 |
| `BenchmarkCodexSetup/warm` | 0.273 | 0.277 |

Host contention widened the ranges for both revisions. Materialization
ranged from 0.407 to 0.976 ms before and from 0.627 to 1.125 ms after.
Cold setup ranged from 23.799 to 31.596 ms before and from 25.173 to
111.435 ms after. These measurements leave the ARM64 release budgets
unverified.

## Combined code-mode lane (2026-12-02)

Linux amd64, Intel i9-12900K, Go 1.27.3. Five interleaved samples with
the 32 MiB fixture, using the ten-iteration commands above with
`PATH=/usr/bin:/bin` and CPUs 2 and 4.

| Benchmark | Before (`b1c86450`, ms) | Combined (`43eb269e`, ms) |
| --- | ---: | ---: |
| `BenchmarkMaterializationHome` | 1.203 | 1.117 |
| `BenchmarkCodexSetup/cold` | 44.989 | 44.102 |
| `BenchmarkCodexSetup/warm` | 0.555 | 0.722 |

Other fleet builds and tests were active during these measurements. Cold
setup ranged from 31.981 to 58.455 ms on the baseline and from 28.917 to
56.479 ms on the combined branch. The paired reference measurements follow.

## Agentpack v2 combined launch check (2026-12-02)

Compared `b1c86450` with `364c4f30`, using the 32 MiB history fixture, a
minimal `PATH=/usr/bin:/bin`, and the same temporary filesystem for both
binaries. Runs alternated revision order over five pairs. Timing is in ms/op.

| Benchmark | ARM64 ext4 before | ARM64 ext4 after | ARM64 budget | amd64 tmpfs before | amd64 tmpfs after |
| --- | ---: | ---: | ---: | ---: | ---: |
| `BenchmarkMaterializationHome` | 0.857 | 0.895 | <1 | 0.493 | 0.495 |
| `BenchmarkCodexSetup/cold` | 18.667 | 18.282 | <20 | 8.483 | 8.944 |
| `BenchmarkCodexSetup/warm` | 0.517 | 0.744 | <1 | 0.194 | 0.194 |

The reference run on `oracle-vm` used 10 iterations per sample. A 100-iteration
ARM64 repeat measured 0.806 → 0.872 ms for materialization and 0.427 → 0.397 ms
for warm setup. The amd64 tmpfs run used 100 iterations and CPUs 6 and 8.
A 10-iteration amd64 ext4 comparison gave 0.457 → 0.539 ms for materialization,
13.957 → 10.914 ms for cold setup, and 0.197 → 0.211 ms for warm setup.

Build each revision's `./internal/sync` test binary and use the two separate
benchmark commands above with `-test.cpu=2`. Build the baseline using its
pinned cr-sqlite library and `CGO_ENABLED=1`. Build the combined revision using
`CGO_ENABLED=0`. Run each sample on the target architecture.

## macOS Claude credential fallback (2026-12-04)

Linux amd64, Intel i9-12900K, Go 1.27.3. Compared `131f15a1` with the patch
using `go test ./internal/sync -run '^$' -bench '^(BenchmarkMaterializationHome|BenchmarkCodexSetup)$' -cpu=2 -benchtime=20x -count=5`.

| Benchmark | Before (ms/op) | After (ms/op) |
| --- | ---: | ---: |
| `BenchmarkMaterializationHome` | 0.394 | 0.386 |
| `BenchmarkCodexSetup/cold` | 9.229 | 8.473 |
| `BenchmarkCodexSetup/warm` | 0.137 | 0.139 |
| `BenchmarkCodexSetup/warm-packages` | 6.134 | 5.999 |

On the affected Mac mini, the gateway's `acp_adapter` span was 344 ms before
and 350 ms after for new Claude chats in the same workspace. These are single
live observations. The patched chat received a Claude reply.

## Private crew ACP launch (2026-12-07)

Linux amd64, Intel i9-12900K, Go 1.27.3. Baseline 6d230693. Built both
internal/sync test binaries and alternated their execution order over five
pairs with TMPDIR=/dev/shm and these flags on each binary:

```sh
/path/to/sync.test -test.run='^$' -test.bench='^(BenchmarkMaterializationHome|BenchmarkCodexSetup)$' -test.cpu=2 -test.benchtime=20x
```

| Benchmark | Before (ms/op) | After (ms/op) |
| --- | ---: | ---: |
| BenchmarkMaterializationHome | 0.754 | 0.614 |
| BenchmarkCodexSetup/cold | 14.040 | 14.549 |
| BenchmarkCodexSetup/warm | 0.295 | 0.181 |
| BenchmarkCodexSetup/warm-packages | 10.744 | 9.670 |

Cold samples varied from 11.802 to 150.174 ms before and from 7.265 to
41.707 ms after while fleet work continued on this host. These measurements
cover ordinary launch setup. The Main host's live crew isolation and provider
latency remain unmeasured.

### Codex rollout recovery (December 8, 2026)

Staged Codex homes share the native thread writer locks so Agentpack can repair an inactive rollout safely. The rollout scan runs only when opening an existing ACP thread. It reads that thread's file after staging, outside the setup benchmarks.

Medians of five alternating runs of 10 iterations on the Linux ARM64 reference host and on an Apple M1, in milliseconds. Baseline commit: 48a421cb.

| Host | Benchmark | Before | After |
| --- | --- | ---: | ---: |
| Linux ARM64 | Materialization home | 0.972 | 0.911 |
| Linux ARM64 | Codex setup, cold | 17.944 | 18.022 |
| Linux ARM64 | Codex setup, warm | 0.544 | 0.717 |
| Linux ARM64 | Codex setup, warm with packages | 18.900 | 18.981 |
| Apple M1 | Materialization home | 0.780 | 0.811 |
| Apple M1 | Codex setup, cold | 53.306 | 53.211 |
| Apple M1 | Codex setup, warm | 0.687 | 0.746 |
| Apple M1 | Codex setup, warm with packages | 23.289 | 23.052 |

Build the benchmark binary with `go test -c ./internal/sync` on each revision, then alternate the two binaries five times with `GOMAXPROCS=2 ./sync.test -test.run '^$' -test.bench '^(BenchmarkMaterializationHome|BenchmarkCodexSetup)$' -test.cpu=2 -test.benchtime=10x` on the same host and a canonical temporary directory.

### Saved Library packages

Alternating baseline and candidate binaries on the same Linux x86_64 host,
medians of five runs of 15 iterations. The baseline was the parent of the
project artifact discovery commit. The benchmark exercises ordinary launches;
Library state is opened lazily for a Library lookup or cold cache restoration.

| Benchmark | Before (ms) | After (ms) |
|---|---:|---:|
| MaterializationHome | 0.436 | 0.441 |
| CodexSetup/cold | 9.002 | 9.342 |
| CodexSetup/warm | 0.149 | 0.146 |
| CodexSetup/warm-packages | 5.982 | 6.031 |

Build the benchmark binary with `go test -c ./internal/sync` for each revision.
Alternate the binaries with `GOMAXPROCS=2` and the following arguments.

```bash
-test.run '^$' -test.bench '^(BenchmarkMaterializationHome|BenchmarkCodexSetup)$' -test.cpu 2 -test.benchtime 15x
```

### Claude ACP workflow replacement (December 11, 2026)

Five alternating runs of the setup benchmarks on Linux x86_64, comparing
`9bd0b5fb` with the Claude ACP environment change. These measure Agentpack
setup. Claude's own startup is outside the benchmark.

| Benchmark | Before (ms) | After (ms) |
|---|---:|---:|
| MaterializationHome | 0.436 | 0.435 |
| CodexSetup/cold | 20.214 | 17.339 |
| CodexSetup/warm | 0.159 | 0.154 |

### Sync and staging harness registration

Medians of five alternating runs of 15 iterations on Linux x86_64
(Intel Core i9-12900K), comparing `7d1b0eca` with the registry refactor.
Build both revisions with `CGO_ENABLED=0 go test -c ./internal/sync` and use
the arguments from the Saved Library packages benchmark above.

| Benchmark | Before (ms) | After (ms) |
|---|---:|---:|
| MaterializationHome | 0.447 | 0.441 |
| CodexSetup/cold | 12.957 | 12.355 |
| CodexSetup/warm | 0.156 | 0.160 |
| CodexSetup/warm-packages | 6.492 | 6.251 |

## Native package-manager rollout on Linux ARM64 (2026-12-14)

Five alternating runs on the ARM64 reference host used the same 32 MiB history
fixture, two Go scheduler threads, and 20 iterations per sample. The baseline
`e109c8ac` ran with `AGENTPACK_IMPL_PM=go`. The candidate `e779ae39` received the
locally built ARM64 `libap_pm.so` through `AGENTPACK_LIB_PM`.

| Benchmark | Baseline | Candidate | Budget |
| --- | ---: | ---: | ---: |
| `BenchmarkMaterializationHome` | 0.880 ms | 0.887 ms | <1 ms |
| `BenchmarkCodexSetup/cold` | 18.417 ms | 18.028 ms | <20 ms |
| `BenchmarkCodexSetup/warm` | 0.351 ms | 0.411 ms | <1 ms |
| `BenchmarkCodexSetup/warm-packages` | 17.321 ms | 17.126 ms | — |

Build each revision’s executable with `CGO_ENABLED=0 GOOS=linux GOARCH=arm64 go test -c ./internal/sync`.
Run the executables natively on ARM64, alternating revisions for five rounds.

```sh
GOMAXPROCS=2 "$bench_binary" -test.run='^$' \
  -test.bench='^(BenchmarkMaterializationHome|BenchmarkCodexSetup)$' \
  -test.cpu=2 -test.benchtime=20x
```

After the Linux staging snapshot landed, a second five-pair run compared
`b6bf35bf` (native PM) with `e109c8ac` (forced Go) on the same host and fixture.

| Benchmark | Forced Go | Native PM with staging snapshot |
| --- | ---: | ---: |
| `BenchmarkMaterializationHome` | 0.895 ms | 0.880 ms |
| `BenchmarkCodexSetup/cold` | 18.968 ms | 18.193 ms |
| `BenchmarkCodexSetup/warm` | 0.346 ms | 0.366 ms |
| `BenchmarkCodexSetup/warm-packages` | 17.197 ms | 17.075 ms |

A third five-pair run used candidate `4d3bd0d8` against the same forced-Go
baseline and fixture. All three reference medians remained within budget.

| Benchmark | Forced Go | Integrated candidate |
| --- | ---: | ---: |
| `BenchmarkMaterializationHome` | 0.901 ms | 0.885 ms |
| `BenchmarkCodexSetup/cold` | 18.457 ms | 18.720 ms |
| `BenchmarkCodexSetup/warm` | 0.359 ms | 0.341 ms |
| `BenchmarkCodexSetup/warm-packages` | 17.182 ms | 17.483 ms |

A fourth five-pair run included live-digest scratch reuse at `9b919b53`.
On the same host and fixture, native PM recorded 0.879 ms for home
materialization, 18.800 ms for cold setup, 0.346 ms for warm setup, and
17.320 ms for warm setup with packages. The paired forced-Go medians were
0.874 ms, 18.502 ms, 0.334 ms, and 17.180 ms.

### Streaming GitHub blob package-root discovery

Cold GitHub blob materialization now feeds batches of repository-relative tar
header names to PM ABI op 12. It keeps scanning after a match to preserve tar
read errors. Go still decodes gzip and tar, owns extraction and cache writes,
and selects the same prefix when the capability is unavailable or
`AGENTPACK_IMPL_PM=go` is set. Cached warm launches do not run this scan.

Five alternating native/forced-Go runs on the Linux ARM64 reference host,
with two scheduler threads and 300 ms per sample, used the same deterministic
4,001-header archive. The inventory reference is the previous scan and
selection, run in the native process for the comparison below.

| Package-root scan | Median time | Median Go bytes/op |
| --- | ---: | ---: |
| Full inventory | 16.512 ms | 2,112,501 |
| Bounded native scan | 16.002 ms | 1,789,790 |
| Bounded forced-Go scan | 15.963 ms | 1,891,978 |

Build the library in release mode and build `go test -c ./internal/cache`.
Set `AGENTPACK_LIB_PM` to the absolute library path and alternate
`AGENTPACK_IMPL_PM=native` and `AGENTPACK_IMPL_PM=go` with this command.

```sh
GOMAXPROCS=2 "$cache_test" -test.run '^$' -test.bench '^BenchmarkArchivePackagePrefix$' -test.cpu 2 -test.benchtime 300ms
```

The five-pair ARM64 startup check used 20 iterations per sample and the 32 MiB
history fixture above. It reused the baseline executable from `fd1d9ec6`, which
has the same startup and PM sources as the integrated base `d3b59da2`.

| Benchmark | Baseline | Candidate | Budget |
| --- | ---: | ---: | ---: |
| MaterializationHome | 0.626 ms | 0.645 ms | <1 ms |
| CodexSetup/cold | 19.709 ms | 18.941 ms | <20 ms |
| CodexSetup/warm | 0.363 ms | 0.373 ms | <1 ms |
| CodexSetup/warm-packages | 17.054 ms | 17.513 ms | — |

### Owned live digest results

On Linux amd64 and ARM64, a second ABI digest of the 128-file live fixture
allocates zero Rust bytes with a free output slot. The ABI test keeps eight
results outstanding, checks that the ninth uses one 79-byte heap allocation,
and verifies reuse after a cross-thread free. It also checks concurrent result
addresses and re-walks after link and file-content changes. Output lifetime
extends through handle close and ends at ap_pm_free.

Five alternating ARM64 runs used one Go sync test executable from 44a0c1e3,
the prior Linux library from 2d4a86bf, and the pooled-output library. The Linux
digest path in the prior library is equivalent to the integrated base. The
runs used two scheduler threads, 20 iterations, and the 32 MiB history fixture.

| Benchmark | Prior library | Pooled outputs | Budget |
| --- | ---: | ---: | ---: |
| MaterializationHome | 0.645 ms | 0.648 ms | <1 ms |
| CodexSetup/cold | 19.514 ms | 19.165 ms | <20 ms |
| CodexSetup/warm | 0.454 ms | 0.379 ms | <1 ms |
| CodexSetup/warm-packages | 17.273 ms | 17.258 ms | — |

### Windows regular staging listing

On Windows, PM capability bit 33 enables the regular-file listing. The list is
sorted by slash-separated relative path, and reparse points or names that Rust
cannot represent as UTF-8 use the Go walk. Go still fingerprints metadata and
reads executable streams when planning file copies. PM 0.1.1 uses the Go list.
Windows MSVC testing exercised an NTFS directory junction, slash-path ordering,
PM 0.1.1 fallback, and native/forced-Go staging plan equality with an executable
support file. The offline MSVC build used a scratch workspace containing PM, its
local dependencies, and the harness fixture.

Five alternating runs on Linux ARM64 used the same Go sync test executable,
with the library from d7928bca as baseline. Each run used two scheduler threads,
20 iterations and the 32 MiB history fixture.

| Benchmark | Baseline | Candidate | Budget |
| --- | ---: | ---: | ---: |
| MaterializationHome | 0.637 ms | 0.632 ms | <1 ms |
| CodexSetup/cold | 18.830 ms | 18.903 ms | <20 ms |
| CodexSetup/warm | 0.355 ms | 0.389 ms | <1 ms |
| CodexSetup/warm-packages | 17.131 ms | 17.150 ms | — |

### Coalesce launch orphan scans on the ARM64 reference host

Five quiet alternating pairs compared
`157f46f7f22437798d6691c572dedb06f6cd7dc9` with
`886fd0ad4cc145a4ac597273d5fa88cde5a3cfad` on Linux ARM64. The host had
88 GiB free before benchmarking. Code Mode released the benchmark window.
Two one-second readings above the 75% idle threshold preceded each pair
(98/97, 97/98, 98/98, 98/76, and 98/97 percent). Both binaries used the
same 32 MiB fixture, `GOMAXPROCS=2`, `-test.cpu=2`, 20 iterations per sample,
and published PM 0.1.2 library SHA-256
`e2484df09f3f2fe9fac3976b0705b615e65d94410d6b332c17a9fe2aee9dbfff`. Run
`^BenchmarkMaterializationHome$` and `^BenchmarkCodexSetup$/^(warm|cold)$`
separately with `-test.run '^$'` and alternate binary order between pairs.

| Benchmark | Base samples, ms | Candidate samples, ms | Base → candidate median, ms | Budget, ms |
| --- | --- | --- | --- | --- |
| Home materialization | 0.642, 0.682, 0.655, 0.642, 0.630 | 0.650, 0.640, 0.646, 0.711, 0.629 | 0.642 → 0.646 | <1 |
| Codex cold | 17.853, 18.676, 18.030, 18.811, 19.101 | 17.465, 18.048, 17.746, 18.204, 17.451 | 18.676 → 17.746 | <20 |
| Codex warm | 0.338, 0.405, 0.336, 0.353, 0.382 | 0.355, 0.507, 0.444, 0.322, 0.341 | 0.353 → 0.355 | <1 |

A separate 120-iteration baseline CPU profile attributed 0.74 of 1.96 sampled
CPU seconds to orphan scans. Go's syscall trace also measured 1.71 seconds in
`fsync` across goroutines. The change coalesces background orphan scanning
for the same parent and prefix in one process, with a one-minute retry interval.
Explicit sync still sweeps immediately. Generation leases, staging journals,
and file durability stay in place. The candidate's 120-iteration profile
sampled 1.23 CPU seconds, including 0.01 seconds in the orphan scan. Its instrumented cold
run measured 20.285 ms. The release budget above uses the five 20-iteration
samples without profiling.

### Frozen v0.14.34 ARM64 startup check

On December 14, 2026, Oracle Linux ARM64 had 87 GiB free before and after the
five paired samples. The baseline was 157f46f7f22437798d6691c572dedb06f6cd7dc9
and the frozen product candidate was d6d946ba1ea6b99f2e0fd08d8bb4d3defec7b415.
Both used the official PM 0.1.2 Linux ARM64 asset, whose SHA-256 matched the
published manifest at e2484df09f3f2fe9fac3976b0705b615e65d94410d6b332c17a9fe2aee9dbfff.
The CGO-disabled test binaries had SHA-256
3a14883b2573b49c423cf9fbff471d316300ec7850e24349c931bb0684a9dec0 for the baseline
and 6594ece3ea752c57d422691dea6f6dd91dba5d197b2927771d80bf745591667e for the candidate.

Each binary used GOMAXPROCS=2, -test.cpu 2, -test.benchtime 20x and the original
32 MiB history fixture. The order alternated by pair. Each pair began after two
one-second CPU idle observations: 97/96%, 97/98%, 91/98%, 98/94%, and 96/94%.

| Benchmark | Baseline samples (ns/op) | Frozen samples (ns/op) | Baseline / frozen median (ms) | Budget (ms) |
| --- | --- | --- | ---: | ---: |
| MaterializationHome | 822684, 632646, 645684, 713679, 621176 | 634844, 635794, 653172, 633226, 645764 | 0.646 / 0.636 | 1 |
| CodexSetup/cold | 19911940, 18946173, 19825807, 19507801, 20808576 | 17440691, 18429234, 18972502, 18065723, 18032519 | 19.826 / 18.066 | 20 |
| CodexSetup/warm | 349742, 341986, 344592, 376877, 363538 | 373990, 350446, 326588, 413113, 321882 | 0.350 / 0.350 | 1 |

Every frozen-candidate sample was below its release budget.

## Prepared Claude ACP launch on Linux amd64 (2026-12-14)

The native prompt change isolates the Claude adapter in its own process group.
Five alternating pairs on local Linux amd64 used release hosts from
105406fc and a1b60eb1, with the same verified ABI 1.3 Claude library,
DB library, and synthetic Node ACP adapter. These timings start at the HTTP
launch request with staging already prepared. The first launch and the resume
start separate adapter processes. Warm reuse sends a second launch request to
an adapter that is already running. Local free disk was 277 GiB.

| Launch | Before median | After median |
| --- | ---: | ---: |
| Cold new session | 24.073 ms | 24.415 ms |
| Warm adapter reuse | 0.430 ms | 0.435 ms |
| Cold saved-session resume | 24.204 ms | 25.110 ms |

Build both release hosts from `rustlibs/` with
`cargo build --locked --offline --release -p ap-host`. The launch timings are
logged by `TestRustGatewayClaudeLaunch` in
`integration/rust_host_claude_launch_linux_test.go`. Use the same fixture setup
and first three successful launch requests for both hosts and alternate run
order. Supply the binaries through `AGENTPACK_RUST_HOST` and keep
`AGENTPACK_RUST_DB` and `AGENTPACK_RUST_CLAUDE` fixed. The fixture requires
Node and synthetic ACP only. These HTTP launch measurements cover a separate
path from the Linux ARM64 Go setup budgets.

## Private Claude launch state on Linux amd64 (2026-12-15)

Five alternating pairs used the release host from `0071b75b` and the same base
with the private launch-state writer. Both arms used the same Go integration
test binary, DB and Claude libraries, and synthetic Node ACP adapter. Run
`TestRustGatewayClaudeLaunch` as above and also collect its `Claude Go-recorded
launch` timing, which exercises the shared provenance check. All ten runs passed.

| Launch | Baseline median (ms) | Candidate median (ms) |
| --- | ---: | ---: |
| Cold new session | 27.389 | 27.947 |
| Warm adapter reuse | 0.415 | 0.426 |
| Cold saved-session resume | 26.180 | 28.106 |
| Go-recorded launch | 29.197 | 31.294 |

Go-recorded samples in milliseconds were 29.197, 28.438, 29.050, 31.174 and
138.916 before, and 29.331, 29.884, 37.114, 31.953 and 31.294 after. These are
end-to-end HTTP and adapter startup timings. The private writer runs only from
`ap pm stage-launch-state`.

## Orphan staging cleanup launch smoke (2026-12-18)

Five alternating pairs on the Apple M1 host compare the debug host at
`41905ba6` with the orphan cleanup change. Both use the same pinned PM and
Codex libraries, isolated agent homes, a short private staging root under
`/tmp`, and a `CODEX_PATH` executable that exits immediately. Run
`ap-host --debug codex` in a fresh directory with an empty dependency
manifest and a v2 lock, then run it again in the same directory. Check
`fast-sync=false` on the first invocation and `fast-sync=true` on the second.
These are end-to-end CLI timings in milliseconds, including process startup and
exit. The Linux ARM64 setup benchmark measures only setup.

| Launch | Before median (range) | After median (range) |
| --- | ---: | ---: |
| Fresh project | 154.95 (134.68–168.03) | 167.32 (150.71–176.90) |
| Verified warm | 96.32 (82.90–99.12) | 96.01 (92.14–99.39) |

A fresh build records up to two project markers before starting the background
sweep. Warm launches return through the existing verified fast path before
reaching either operation.

### Codex Rust launcher on the Linux ARM64 reference host

On December 18, 2026, the Rust host at `384c3629` met all three setup budgets on the
Colima Linux ARM64 reference host. Each sample averaged 40 iterations. The fixture
used a 32 MiB ignored history file, temporary homes on `/dev/shm`, and the PM and
Codex libraries built from the same commit. Cold setup removes the saved launch
record before each measurement. Warm setup verifies reuse of the published generation.

| Benchmark | Samples in ns/op | Median | Budget |
| --- | --- | --- | --- |
| BenchmarkMaterializationHome | 430230, 315302, 242012, 145100, 210523 | 0.242 ms | <1 ms |
| BenchmarkCodexSetup/cold | 6960665, 6611768, 6677832, 7149151, 6618581 | 6.678 ms | <20 ms |
| BenchmarkCodexSetup/warm | 134040, 120822, 158729, 112939, 125549 | 0.126 ms | <1 ms |

The integrated host at `1ed1816e` passed the same benchmark on December 18, 2026,
after the Windows launcher and staging changes and the shared fingerprint changes.

| Benchmark | Samples in ns/op | Median | Budget |
| --- | --- | --- | --- |
| BenchmarkMaterializationHome | 412991, 218455, 209279, 159757, 124624 | 0.209 ms | <1 ms |
| BenchmarkCodexSetup/cold | 6240861, 5695100, 5583283, 5543302, 5493381 | 5.583 ms | <20 ms |
| BenchmarkCodexSetup/warm | 166059, 109111, 114793, 113283, 112517 | 0.113 ms | <1 ms |

From `rustlibs/`, build the release tests and PM and Codex libraries for
`aarch64-unknown-linux-gnu`. On the reference host, point
`AGENTPACK_RUST_PM` and `AGENTPACK_RUST_CODEX` at those binaries and place
`HOME`, `AGENTPACK_HOME`, `AGENTPACK_STAGING_ROOT`, and the native home and XDG
variables checked by the test under a fresh `AGENTPACK_BENCH_SANDBOX`. Run the
host test binary with `--ignored --exact launch::codex::startup::benchmark_startup
--nocapture --test-threads=1`.

### Windows Codex warm-generation fix

The Colima Linux ARM64 benchmark passed for the Windows credential-path fix at `b167520a`
on December 18, 2026. A rerun of the pre-merge launch and staging baseline at `1ed1816e`
used the same 32 MiB ignored history fixture and five samples of 40 iterations each.
Warm setup asserts that every iteration reuses the initial generation.

| Benchmark | Baseline samples (ns/op) | Candidate samples (ns/op) | Median baseline → candidate | Budget |
| --- | --- | --- | ---: | ---: |
| BenchmarkMaterializationHome | 845276, 112711, 92372, 109469, 83418 | 325027, 107741, 130240, 121109, 111466 | 0.109 → 0.121 ms | <1 ms |
| BenchmarkCodexSetup/cold | 7878963, 6773646, 6373286, 6239682, 5953908 | 7728569, 7315456, 7376917, 7099607, 6904577 | 6.373 → 7.315 ms | <20 ms |
| BenchmarkCodexSetup/warm | 124169, 108597, 112625, 118912, 105337 | 141765, 118482, 115647, 107781, 108729 | 0.113 → 0.116 ms | <1 ms |

### Library artifact publication

On December 19, 2026, the Library publication change passed the Colima Linux ARM64
startup benchmark. The run used the same five samples of 40 iterations and the
32 MiB ignored history fixture described above.

| Benchmark | Samples in ns/op | Median | Budget |
| --- | --- | --- | --- |
| BenchmarkMaterializationHome | 358560, 139675, 99955, 156162, 124598 | 0.140 ms | <1 ms |
| BenchmarkCodexSetup/cold | 6949586, 6524489, 6407956, 6529674, 6451567 | 6.524 ms | <20 ms |
| BenchmarkCodexSetup/warm | 145504, 109395, 105542, 104553, 105762 | 0.106 ms | <1 ms |

The Linux release replays passed extract, put-back, competing-provider refusal,
and unverified-provider refusal in three runs of 2.86 s, 2.51 s, and 2.17 s for
all four cases combined. Each case kept its 1.5 s HTTP request deadline and
2 s end-to-end budget. Run the Go-free parity executable
with the PM, DB and seven harness libraries pinned and a short isolated home on
the same filesystem as staging.

On the shared macOS host, alternating debug builds of the live Go/Rust Library
fixture measured the apply requests below. The baseline was b7aa2c51. Values
are seconds for the initial apply in each run, excluding the idempotent retry.
Both operations returned the expected result in all four runs.

| Apply request | Baseline samples (s) | Publication change samples (s) |
| --- | --- | --- |
| Extract, first staging in gateway | 2.443, 4.344 | 3.973, 2.900 |
| Put-back, same gateway | 1.496, 4.726 | 1.372, 1.416 |

Before the change, the first mode spent 1.2 s loading the seven harness libraries
in a cold gateway. Durable tree flushes took 0.52–0.73 s per apply under load.
The change overlaps independent mode preparation, batches durable writes before
releasing publication locks, and reuses the recorded schema in the replay setup.
The macOS debug and release replays still timed out on cold apply.

#### macOS apply deadline follow-up

The cold artifact-move profile on December 19, 2026 measured 1.53 s for the
first extract mode, including about 1.2 s in the first load of the seven native
renderers. Candidate tree flushes took 0.52 s during extract and 0.73 s during
put-back. The checkout mutation and index update took 0.26 s and 0.24 s.

A second Mac mini profile used the first optimization commit (`2583dc0c`), the
same nine native library builds for both arms, fresh isolated homes, and
serial Go and Rust test lanes. The first Rust extract took 3.098 s over HTTP.
Staging preparation took 1.851 s, candidate flushes took 0.348 s, and checkout
mutation took 0.212 s. The following put-back took 1.466 s, including 0.458 s
for staging preparation, 0.311 s for candidate flushes, and 0.209 s for checkout
mutation. The same fixture on `bbde792c` took 1.353 s to extract and 1.090 s to
put back. Both runs passed the Go/Rust comparisons.

The follow-up warms the verified renderers during artifact review on macOS and
still checks the pins at use. It prepares independent modes in parallel and
flushes the worktree backup alongside staging. Candidate tree flushes, inventory
checks, and private pointer preparation overlap. The journal and all data and
validation barriers precede publication, and the final inventory is verified
after the checkout changes. The selected index and HEAD checks use the existing
Git library for ordinary checkouts, with Git available for unsupported index
shapes. The update uses Git, and the host checks the resulting index.

The recorded extract and put-back tests check the individual 1.5 s apply budgets
and the existing 2 s end-to-end budgets. From `rustlibs/`, build the debug host
and `parity_replay` test binary, pin the PM, DB, and seven harness libraries, then
run the two recorded Library apply cases and both provider refusal cases. Run
them with a short isolated temp home and without Go on PATH.

GitHub-hosted macOS ARM64 run `50472414111`, attempt 2, passed all four cases
in three consecutive runs. The apply samples below are milliseconds. Each
individual replay also passed its 2 s end-to-end assertion.

| Apply | Hosted samples (ms) |
| --- | --- |
| Extract | 604, 675, 759 |
| Put-back | 518, 501, 755 |

The first hosted attempt passed two rounds before a put-back request timed
out in the third. The shared Mac mini also saw intermittent timeouts during
the strict replay runs. Its passing round measured 1.185 s for extract and
0.971 s for put-back.

## Global packages (2026-12-24)

Linux x86_64 (24 cores, shared, load average about 13, `taskset -c 0-3`), release
builds of `887079a1` and the finished global packages change, the same release
PM and Codex libraries, and isolated directories under `/dev/shm`. This is not
the ARM64 reference host: `benchmark_startup` was patched locally to accept
x86_64. Ten alternating runs; each value is the median of the run medians
(individual runs spread widely under this load).

"With a global file" holds two MCP servers, one scoped to a repository, so the
launch reads the project's `origin` remote.

| Benchmark | Before | No global file | With a global file | Budget |
| --- | ---: | ---: | ---: | ---: |
| `BenchmarkMaterializationHome` | 97 µs | 97 µs | 274 µs | <1 ms |
| `BenchmarkCodexSetup/warm` | 137 µs | 95 µs | 450 µs | <1 ms |
| `BenchmarkCodexSetup/cold` | 8.98 ms | 8.85 ms | 10.9 ms | <20 ms |

Two of ten runs of each build without a global file stopped in the cold loop
with `current.lock: operation would block` (the background reclaim of the
previous iteration), so their cold value is from eight runs.