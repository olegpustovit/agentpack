# Native release qualification

Current Rust candidates use the [staged cutover gate](#staged-cutover-gate).
The Go-host procedures and results in the earlier sections are historical.
Run those procedures from their recorded revisions.

The library-tag job runs source parity against the tagged revision on Linux amd64. PM tags also run Windows linked marketplace parity on the built DLL. The jobs upload test events and command logs, including on failure. The separate five-target build matrix records each release artifact's SHA-256, ABI and capability bits after an actual native call. A missing required test, skipped required test or failed comparison fails qualification. Ordinary product releases run the packaged PM and UI smokes.

## Reproduce locally

Run from the checkout root with the repository's Go and Rust toolchains and jq. Use a fresh report directory for each run. The script's tag argument selects the suite. Check out the tag to test its source revision.

PM qualification takes the built release library and records its SHA-256. It
requires the packaged library to handle overlay planning, lock-pin validation,
cache-tree preparation, linked marketplace providers, and project lock and
manifest decoding. The linked fixture also checks that a link leaving the
catalog cannot materialize the overlay. On Linux amd64, build and run the
current pin from the same revision.

    ./scripts/build-release-lib.sh pm linux amd64 .release-assets/native-input
    ./scripts/qualify-release-lib.sh "lib/pm/v$(cat scripts/release-pm-version)" .release-assets/reports/pm \
      .release-assets/native-input/libap_pm-linux_amd64.so

On Windows amd64, pass the built `libap_pm-windows_amd64.dll` to the same
script from Git Bash. It exercises op 22 and checks linked output, escaping
links, and NTFS junctions. The runner must be able to create relative symlinks
and junctions.

    for library in db secrets harness/{agy,claude,codex,cursor,grok,omp,opencode}; do
      report=$(echo "$library" | tr / _)
      ./scripts/qualify-release-lib.sh "lib/$library/v0.1.0" ".release-assets/reports/$report" || break
    done

With verified product downloads in `$dist`, use a scratch directory. The extraction and manifest checks can run on any host for all five targets. Run the ABI and UI smokes on a matching host. The last command adds glibc loader evidence on Linux amd64. It also accepts the absolute path to the executable from the installer.

    (cd "$dist" && sha256sum -c checksums.txt)
    work=$(mktemp -d)
    for target in linux/amd64 linux/arm64 darwin/amd64 darwin/arm64 windows/amd64; do
      python3 scripts/release-native.py extract "$dist" "$work/$target" "$target"
    done
    mkdir "$work/maps"
    tar -xzf "$dist/ui-sourcemaps_0.14.33.tar.gz" -C "$work/maps"
    for target in linux/amd64 linux/arm64 darwin/amd64 darwin/arm64 windows/amd64; do
      python3 scripts/release-native.py ui-digests "$work/$target" "$work/maps/assets"
    done
    python3 scripts/release-native.py smoke "$work/linux/amd64" linux/amd64
    python3 scripts/release-native.py smoke-external-ui "$work/linux/amd64" linux/amd64
    AGENTPACK_RELEASE_AP="$work/linux/amd64/ap" AGENTPACK_TRACE_PM_LOADER=1 \
      go test -count=1 -v ./integration -run '^TestInstalledReleasePMParity$'

## Packaged PM archive and metadata verification

Use the extracted product with its `release-manifest.json` and versioned PM
library. The probe discovers the packaged library through the manifest and
checksum checks, exercises ops 12 and 13, and materializes through the normal
cache entry point. Its in-process HTTP transport accepts exactly one request.

    AGENTPACK_TEST_PACKAGED_PM="$work/linux/amd64" \
      go test -count=1 -v ./internal/cache -run '^TestPackagedPMArchive$'

The archive has an ancestor marker and a deeper marker in a later header
batch, adjacent prefixes, a repeated path requiring canonicalization, an
executable file, and a rejected link with executable fallback. The probe must
resolve the deeper package, preserve the expected contents and execute flags,
and produce the pinned digest. Windows also checks native file listing, the
execute stream and its mismatch, the staging plan, and junction exclusion.

The CLI smoke still runs the supplied product binary through `sync` and
`sync --verify-only`. It now isolates an execute metadata edit before the
content edit and checks the same expected and actual cache digests in both
modes. The archive fixture uses a probe with the published library, while the
CLI smoke observes the product binary. On glibc the optional loader trace
checks that the CLI maps the library in default mode.

At `dde3ebca`, both probes passed on Linux amd64, Linux ARM64, and Windows
amd64 using the official PM 0.1.2 manifest
`a4443a8288b7f87ad8352cfe7300fccc16c446c751b7378d04d5009273042653`. All
three matched the archive fixture digest
`sha256-tree-v2:569086e02924ec7b295bded6da89ddd0c58527fd53db5fb1078879f8510f8122`.
The host binaries were local builds placed in the installed layout. The
extended CLI smoke also passed with the published v0.14.33 Linux amd64
binary and its original PM 0.1.1 pin. That historical archive probe also ran a
forced Go lane.

## December 14, 2026 measurements

Linux amd64, source revision `3f8ffb210f40821038a54ffb701147a46ec8b4f5`. These are elapsed times with existing local dependency and build caches. The Go source tests were rerun with `-count=1`.

| Library | Elapsed | Evidence |
| --- | ---: | --- |
| PM | 2.23 s | Native ABI and installed manifest checks, content mismatch, Go fallback, normalized package digest golden |
| DB | 194.31 s | Native and Go suites, with required native pool, apply, capture, replication reads and conflict arbitration cases |
| Secrets | 2.27 s | Native and Go envelope interoperability both ways, installed pin and Go rollback |
| Agy, Claude, Codex | 0.78 s, 0.93 s, 0.90 s | Native harness plan fixtures |
| Cursor, Grok, OMP, OpenCode | 0.58 s, 0.68 s, 1.14 s, 0.70 s | Native harness plan fixtures, including Cursor and OMP typed operations |

The published v0.14.33 tag points to `c678bd5b4b30090c8aa2989be058fedc0d6d99e6`. Its Linux amd64 installer produced binary SHA-256 `00858dc16ecb41cf1f7734c4d904839a29b235f41facebbba0d69b41567c3544` in a scratch directory. The corresponding product archive is `ae1e41593ad3a1fd666243d753dcdb24efa42290f554478135660bcb0ce67c5a`. PM 0.1.1 is the sole library in the product release manifest. Its Linux amd64 SHA-256 is `054f0c4daf0caa0b99ce86385d702a1ee1ed6f89bc14464ad13aaaf31b53895f` (ABI 1.8, capabilities 0x7ff). The exact library reported a cache match and a cache mismatch through the ABI. The installed CLI test took 1.21 s. The loader trace showed PM in default mode, and both default and forced Go rejected the edited tree with the same expected and actual digests.

The independently published DB, Secrets and seven harnesses passed Linux amd64 ABI calls against their pinned hashes. The separately published DB and Secrets also passed the focused Go host parity tests using those exact files. The released DB reported capabilities 0x3ff, which omit the later event-apply operation. Each released harness reported ABI 1.0, while the harness parity times above measure source builds from the integration checkout.

All five product archives contained the same 272-file external UI tree, `7a45ae31b2d6d6d12589679beb56824add4719d2243848f90bc725d054c4fb26`. The associated source-map tree was `bb6409f9cd8051bf06967394521e519c9346c1f9f09a39e52261595519df2d62`. The installed Linux host returned the exact index at both root and SPA routes, plus byte-identical plain and gzip responses for the entry JS. A generated file present only in the external tree proved that lookup used the external bundle. The final served-asset check took 1.22 s.

## Standalone UI update and external-only host

On December 14, 2026 the Linux amd64 v0.14.33 installer scratch copy served the
original bundle, then the update, then the original after rollback. Each probe
started a fresh loopback gateway and checked the served index, entry JS and gzip
bytes. The fixture changed only the index in a copy of the published Vite tree
and passed through the normal `bundle.ts` packager. The verified hash moved from
`7a45ae31b2d6d6d12589679beb56824add4719d2243848f90bc725d054c4fb26` to
`51831f8358ada70d2aac537ded15f8017580f994f3efb5a8eb00cb257a9e600e` and back.
Update took 0.12 s and rollback took 0.08 s. The executable SHA-256 was
`00858dc16ecb41cf1f7734c4d904839a29b235f41facebbba0d69b41567c3544` at all
three points.

The Linux amd64 external-only candidate used the published PM 0.1.1 and the
original UI and map pins. Pinned staging left the Go embed directory untouched.
Go's input list contained no `webdist/` files for the tagged build. The candidate
passed the external UI and PM smokes with those exact assets. The release
workflow selects this mode for `host-snapshot` dispatches.

A local five-target GoReleaser build with the same pins passed in 138.97 s.
A second run using the staged UI and map files and the approved archives took
106.88 s. The publish verification hook matched all five executable hashes and
the replayed Linux package served the pinned UI. The UI and source-map digests
matched on replay. Both builds used snapshot mode with publishing skipped.

## Phase 7 independent libraries

Product archives, installers and the signed DMG carry PM. DB, Secrets and
the harnesses use independent `ap lib upgrade` pins. The Phase 7 test therefore
uses the original product executable and a fresh installed home containing
`libs.lock` and the selected content-addressed asset. Repeat for Linux amd64
and arm64, macOS amd64 and arm64, and Windows amd64. Verify the product
installer or archive checksum before running this lane. Use the existing
signed DMG check separately for the original macOS package.

The published baseline is `v0.1.0` for each independent library. For a product
qualification pin, select an explicitly released version whose manifest and
bytes cover the operations below. The ABI column describes the candidates at
`4bf138e4`. Verify the actual release bytes before choosing a version.

| Library | Candidate ABI | Required parity and rollback |
| --- | --- | --- |
| DB | 1.8, `0x7ffff` | Selected pools and fresh bootstrap, WAL and product replication exchange, capture and typed reads/apply, owner and field arbitration, tombstone collection, replay and page transaction rollback, Go reopening native state. Native apply and capture use their explicit Rust switches. |
| Secrets | 1.0, `0x3` | Authenticated records, Keychain metadata op 5, OAuth refresh and revocation, agent sign-in and Git identity delivery, native and Go envelope interoperability, and installed Go rollback. The baseline reports `0x1` and lacks metadata. |
| Antigravity | 1.1 | Terminal and ACP launch, login, account and steering plans, published ABI 1.0 and forced Go. |
| Claude | 1.3 | Launch, login, account and adapter decisions, terminal session lifecycle (op 10), ACP bootstrap (op 11), published ABI 1.0 and forced Go. |
| Codex | 1.5 | Terminal/ACP plans, auth exit, rollout repair, typed usage and ACP bootstrap (op 12), published ABI 1.0, rebuilt ABI 1.1–1.4 and forced Go. |
| Cursor | 1.2 | Launch and login, typed extension frame rewriting, published ABI 1.0 and forced Go. |
| Grok | 1.2 | Launch/login/adapt and strict ACP launch and tool-policy dispatch, published ABI 1.0 and forced Go. Supply the ABI 1.1 fixture for the intermediate rollback check. |
| OMP | 1.2 | Launch/login/adapt and both steering parity tests, published ABI 1.0 and forced Go. |
| OpenCode | 1.1 | Launch/login/adapt plans, published ABI 1.0 and forced Go. |

From a clean checkout of the product source revision on a matching runner:

    scratch=$(mktemp -d)
    name=harness_grok
    version=VERSION_FROM_QUALIFIED_LIBRARY_RELEASE
    AGENTPACK_HOME="$scratch/home" "$product" lib upgrade "$name" "$version"
    ./scripts/qualify-product-native.sh "lib/harness/grok/v$version" \
      "$product" "$scratch/home" "$scratch/report" "$published_grok_abi_1_0_assets"

For DB or Secrets use `lib/db/v$version` or `lib/secrets/v$version` and omit the
last argument. Each report records the product revision, executable and pin
digests, verified ABI and capabilities, Go loader discovery and named parity
test results. The lane uses the installed library for all fixtures. The DB
lane runs `state-selfcheck` in the product executable with native and forced Go
and checks the exact library load on glibc. Secrets and harness dispatch use
test processes built from the same product revision. Intermediate harness
rollback inputs can use the existing `AGENTPACK_TEST_*_ABI_*_LIBRARY` fixture
variables and should carry their own verified digests. Audit fixture coverage
against any operations added after the candidate revision above.

For hosted evidence, dispatch `host-snapshot` with the usual pinned UI inputs
and one published independent `native_tag`. The snapshot's five product smoke
jobs install that tag with the archived executable and upload `installed-pin-*`
reports. The `--upgrade` path uses a fresh home, fetches the published harness
ABI 1.0 rollback asset when needed, and checks the executable digest before and
after installation. A host snapshot is qualification evidence ahead of a product
release. Phase 7 still requires evidence for the released product itself.

### Claude ABI 1.3 snapshot coverage

The installed-pin lane gives `TestNativePlansMatchGo` the exact
installed Claude library and verified published ABI 1.0 rollback bytes. The parent
test requires ops 10 and 11 directly, checks ACP bootstrap with both values of
the replace-subagents flag, and fails if the native façade falls back during
launch, terminal lifecycle, ACP command or frame rewriting. Published ABI 1.0
and forced Go run the same behavior fixture.

Claude snapshots provision Node 24 and fetch the product checkout's history.
The installed-pin lane rebuilds ABI 1.1 from
`f08ac36a39c9071fcd7e197cb2344b1bbdee3d1f` and ABI 1.2 from
`777d5a21c41fb014673f8f7c86db0ef182adb49c` on the matching runner. These are
fixed ancestors of the product revision. It verifies the commit in each
Git source archive, records the source tree and SHA-256, verifies the rebuilt
library digest and ABI, and keeps those records with the parity report. Local
Claude qualification requires Node, Cargo and those same ancestors.

Each of the native, published ABI 1.0, rebuilt ABI 1.1, rebuilt ABI 1.2 and
forced-Go stdio subtests must report a pass. The packaged-host discovery test
invokes op 1 in the Go test process. Claude's op 10 and 11 evidence also comes
from test processes built from the same product revision. The archived product
itself installs the pin.

### Codex ABI 1.5 snapshot coverage

Codex uses the same Node 24 setup and verified ancestor builds as Claude.
It builds the ABI 1.1–1.4 libraries from `b69bde60`, `ff11d6b6`, `e6cbcd28`,
and `ab51af16`. The candidate fixture requires ACP bootstrap op 12 without
falling back to op 6. The installed-pin report requires seven `acp_stdio`
passes from the candidate, four rebuilt libraries, published ABI 1.0 and
forced Go. Each subprocess checks its staged home and Code Mode settings
and sends a retry frame through the host adapter.

### Phase 7 candidate comparison on December 18, 2026

The candidate baseline is `66e3f7a4`. The previous ABI and capability bits below
come from the published Darwin arm64 libraries after SHA-256 verification against
each release manifest. The candidate values come from the Rust ABI exports at
that revision. PM capabilities vary by platform.

| Library | Previous tag | Published macOS arm64 ABI and caps | Candidate macOS arm64 ABI and caps |
| --- | --- | --- | --- |
| PM | `lib/pm/v0.1.3` | 1.21, `0xdffdff` | 1.30, `0x47fdffdff` |
| DB | `lib/db/v0.1.0` | 1.0, `0x3ff` | 1.19, `0x3fffffff` |
| Secrets | `lib/secrets/v0.1.0` | 1.0, `0x1` | 1.3, `0xfff` |
| Code Mode | First release | — | 1.0, `0x1` |
| Antigravity | `lib/harness/agy/v0.1.0` | 1.0, `0x0` | 1.4, `0x101f` |
| Claude | `lib/harness/claude/v0.1.0` | 1.0, `0x0` | 1.6, `0x81e00` |
| Codex | `lib/harness/codex/v0.1.0` | 1.0, `0x0` | 1.8, `0x7c00` |
| Cursor | `lib/harness/cursor/v0.1.0` | 1.0, `0x0` | 1.5, `0x407f` |
| Grok | `lib/harness/grok/v0.1.0` | 1.0, `0x0` | 1.4, `0x9e000` |
| OMP | `lib/harness/omp/v0.1.0` | 1.0, `0x0` | 1.5, `0x201f` |
| OpenCode | `lib/harness/opencode/v0.1.0` | 1.0, `0x0` | 1.4, `0x807f` |

PM adds tree normalization (25), peer archive entry classification (26), Git
ref, cache key and tag handling (27–29), and staged manifests and seeds (30–31).
After serializing the process-wide allocator tests, PM 0.1.5 passed both Linux
and both macOS build lanes. On Windows amd64 the strict allocation test reported
the following warm-call counts in
[run 50260212324](https://github.com/olegpustovit/agentpack/actions/runs/50260212324).

| PM operation | Allocations | Bytes |
| --- | ---: | ---: |
| 1 Tree digest | 14 | 1,435 |
| 3 Cache verification | 14 | 1,435 |
| 4 Stage files | 8 | 624 |
| 18 Prepare tree | 21 | 2,575 |
| 19 Prepare project tree | 74 | 8,491 |
| 20 Marketplace | 68 | 12,585 |
| 22 Windows linked marketplace | 70 | 12,815 |
| 25 Normalize tree | 7 | 1,140 |

The separate vendor normalization test measured nine allocations totaling
1,312 bytes on Windows. The failed candidate used allocating filesystem paths
for the Windows walker, execute streams and marketplace cursor.

### PM 0.1.6 release

`lib/pm/v0.1.6` published from `5f4d9e52` in
[run 50282711001](https://github.com/olegpustovit/agentpack/actions/runs/50282711001).
All five build lanes and the Linux amd64 and Windows amd64 parity jobs passed.
Windows job 155092841914 passed the warm advertised operations, live digest
and vendor normalization allocation checks. All three kept their strict
zero-allocation limits. The published Windows DLL has ABI 1.28, caps
`0x71feffdff` and SHA-256
`e3727affe74e8ff74a4ddd9ef1b54e3dbc3dcf350987ea6044fbf26013a2e391`.

The macOS arm64 asset passed strict signature and manifest verification. It has
ABI 1.28, caps `0x47fdffdff` and SHA-256
`c54271fb77f17dbf17ab42401daf3214824bc8a07726434591cdaadf621029e8`.
The product from `31cb9994`, SHA-256
`a706d70d84af2f6f04aaab5654611857fcf56581fffd540241d3e79243f10278`, installed
it in a fresh home. Its installed Rust and forced-Go lanes both passed `sync`
and `sync --verify-only`. Both lanes rejected an executable-bit edit and a
file-content edit with the same expected and actual cache digests.

The complete local `qualify-product-native.sh` run passed with the clean
product from `c80b2984`, SHA-256
`3d23bc8a0dbcec770df8a3a1f5df379b44fd2f1124f2ec26ea5f3ac71a277a64`.
The product installed the signed release, discovered the verified top-level
PM pin, passed the installed checksum and ABI smoke, and passed the project,
cache, marketplace, Git, and staging fixtures. The binary, pin, and dylib
hashes matched before and after the suite. A private Go build cache avoided
missing objects observed in the shared cache.

Tree hashing and package verification now require the native PM. The Go
filesystem digest, its read-ahead test, and the forced-Go product digest lane
were removed. The installed-product test still checks the exact mismatch hashes
against an independent in-memory digest. The Go build, `go vet ./...`, seven PM
consumer suites, the PM ABI test, and installed-product regression passed after
the cutover on macOS arm64.

The local macOS arm64 Rust PM release suite and all eleven build budgets
passed. PM's clean and warm medians were 1.586 s and 0.142 s. The Linux ARM64
host startup budgets also passed in the
[Colima measurements](startup-performance.md#phase-7-linux-arm64-reference-2026-12-18).

### PM 0.1.7 staging qualification on December 18, 2026

`lib/pm/v0.1.7` published from `54fa51d8` in
[run 50298801026](https://github.com/olegpustovit/agentpack/actions/runs/50298801026),
following [preflight 50297981449](https://github.com/olegpustovit/agentpack/actions/runs/50297981449).
The five release targets passed the Rust suite and zero-allocation warm gates.
Linux amd64 and Windows amd64 passed release source parity, including the
staged manifest, stage seed and staging snapshot fixtures. Both Darwin
libraries passed strict signature verification. The Windows DLL reported
ABI 1.29 and capabilities `0x77fefffff` with SHA-256
`2f7bde2673a9b53efd6883e928c7745667bc37f7482b960df9d1e1cf3f4b2b0d`.

The local macOS arm64 product from `54eac8cc` had SHA-256
`16341e2847ac3f59d1118a19531f3d2ac4db1b504aff88421586504b2e19a09d`. It installed and
discovered the exact published pin in a scratch home. The installed library
reported ABI 1.29 and capabilities `0x47fdfffff` with SHA-256
`8a04c1dcc137ec3a1a976019037458f26a566c307a7b6904d9a194c2611e5ea4`. The installed-pin discovery,
product sync and integrity checks, stage snapshot, full and metadata-only
manifests, configuration seed, and remaining source parity all passed in
`scripts/qualify-product-native.sh`. The binary, pin, and dylib hashes matched
at the start and end. The packaged smoke verified the release checksums for
all five target assets during staging and loaded the Darwin arm64 asset.

The macOS build budget run passed for all eleven crates. PM measured 2.855 s
clean and 0.151 s warm. Its local release tests and the Windows GNU cross-check
also passed. The product pin now selects PM 0.1.7. Package planning and its
freshness check use the native snapshot and classifier. The Go adapter
requires ABI 1.29 and resolves the published `ap_pm_` symbol prefix.
The Go build, `go vet ./...`, affected package and harness suites, fresh
PM ABI test, and installed-product regression passed after that cutover.

### PM 0.1.8 staging and input coverage on December 18, 2026

`lib/pm/v0.1.8` published from `e4cacde4` in
[run 50304935279](https://github.com/olegpustovit/agentpack/actions/runs/50304935279).
[Preflight 50303712151](https://github.com/olegpustovit/agentpack/actions/runs/50303712151)
passed on all five targets. The tag ran the five Rust release suites and
zero-allocation warm gates plus Linux amd64 and Windows amd64 source parity.
Windows reported ABI 1.30 and capabilities `0x77fefffff` with SHA-256
`a0d6c5569fdec9a7da2bb14576a985c903229540a096be1fa7b849075a1a51b2`.

The staged manifest fixtures cover hard links, explicit executable records,
symlinks, a tree deeper than 32 levels and a non-UTF-8 filename on Linux.
The seed fixture copies into a missing destination and exercises a source
deeper than 64 levels. Source parity also covers multiline, dotted and inline
TOML, app and environment tables, Unicode lock identities and Windows
archive decisions.

The clean macOS arm64 Go product from `e4cacde4` had SHA-256
`c9b771b0c6f89de75011acbef8068d021c930581c00f6ce3525eb226cb1b2d21`.
`qualify-product-native.sh` passed against the installed release. The product,
pin and library hashes matched at both ends of the run. The signed library
reported ABI 1.30 and capabilities `0x47fdfffff` with SHA-256
`ad20b1c6bfcb3432eb6c7140746303780c2449a70e4398d8fa5104598c3d4e1b`.
All target checksums and both Darwin signatures also verified independently.

PM 0.1.8 is the product pin. The Go host requires ABI 1.30 and uses native
staged manifests for both recording and drift checks, native configuration
seeds, and native archive and peer entry decisions. The duplicate Go walks,
copies, archive classifiers and legacy encoded-lock validation were removed.
All eleven Rust build budgets passed. PM's clean and warm medians were 5.906 s
and 0.173 s. The Linux ARM64 startup recheck passed using the exact published
asset. See [the recorded samples](startup-performance.md#with-pm-018-staging).

After the Go cutover and the merge from `origin/dev2`, the clean build at
`2b3b13fd` passed the Go build, `go vet ./...`, affected package suites,
fresh PM ABI test, installed-product sync regression, and packaged archive
probe on macOS arm64. Windows amd64 cross-vet passed for the affected Go
packages. The packaged archive probe discovered the verified bundled pin and
materialized the original pinned fixture digest.

### macOS arm64 installed-product evidence

The product executable from `77d440c60dbd5d13c9fe6da9d8d150ac0089c4f1`
had SHA-256 `2d755f4d8f0b4aeea47b7e22d4f7efd3b91842035e95d8b9b901d390bca6fd64`.
For both lanes the executable, pin and library hashes matched at the start and
end. The product installed each release in a fresh home and the integration
test discovered and verified its pin.

| Tag | Successful release run | Installed dylib SHA-256 | Product qualification |
| --- | --- | --- | --- |
| `lib/harness/agy/v0.1.2` | [50263406100](https://github.com/olegpustovit/agentpack/actions/runs/50263406100) | `c063d9ad42f8bfaefc2b0e99fa928c0df2f380c2b8403491d61f748ad286b915` | ABI 1.4, `0x101f`. Native facade, published ABI 1.0 facade and forced Go all passed. |
| `lib/secrets/v0.1.2` | [50259617405](https://github.com/olegpustovit/agentpack/actions/runs/50259617405) | `ab3c90999d62de8d7092c52531ed7ef183490212a9735906d3ba5d5f9a3c3c66` | ABI 1.3, `0xfff`. Required ops 6–15, Keychain metadata, envelope interoperability and installed pin parity passed. |

Secrets now uses the native Keychain modification-time parser and normal
pin discovery. The Go envelope and delivery code still supports the optional
library when there is no installed pin.

The product executable from `e684e40ddbbd763b493df9bc5e51b6ff193d7b0a`
had SHA-256 `feea6a2a9fa41c32d6db848536cd4d09a19ca3ae585e70a6a6217a31a52257a6`.
The following installed-product lanes each passed pin discovery and the named
parity checks. Claude also passed the rebuilt ABI 1.1 and 1.2 stdio lanes.

| Tag | Successful release run | Installed dylib SHA-256 |
| --- | --- | --- |
| `lib/harness/omp/v0.1.1` | [50258935262](https://github.com/olegpustovit/agentpack/actions/runs/50258935262) | `25f7ae44dc6d40e7ab27b9caa5afd07b95e7bd747ffc40c05a898b53d2033f73` |
| `lib/harness/cursor/v0.1.2` | [50261449710](https://github.com/olegpustovit/agentpack/actions/runs/50261449710) | `9bd03f07cb086b3c5d767aa0c47ba6964e6c95a7b1071c6f076d591a3274137c` |
| `lib/harness/claude/v0.1.2` | [50259626745](https://github.com/olegpustovit/agentpack/actions/runs/50259626745) | `f3d92164d7cdec4d3268fcaf70973d298e856506d79abfef949d1a6d151e78ff` |

OMP now uses native op 6 for steering classification. The Go adapter still
owns ACP envelopes and preserves the user's prompt content. Antigravity uses
native quota and prompt-steering decisions.

Grok `lib/harness/grok/v0.1.2` published in [run 50259635851](https://github.com/olegpustovit/agentpack/actions/runs/50259635851).
The product from `409ec51295bd36955e5e95692736313e13017074` had SHA-256
`283bc47eab8d2fff3a6840b9c31732256c7c9e70f53b33c82f6225423bec23fd`. The installed
Grok library had SHA-256 `5beb1ec707b7d23de2bf23d8c915188ac74f9da8eaaeb86da34b23238d0cc9cf`,
ABI 1.4 and caps `0x9e000`. Plain ACP and Code Mode passed with the published
candidate, published ABI 1.0, locally rebuilt ABI 1.1 and forced Go. Grok now
uses the native decision for MCP permission requests in Code Mode and denies
requests when the policy is unavailable. Cursor uses the native run-error
classifier.

The same product qualified Code Mode `lib/codemode/v0.1.1` from
[run 50260153518](https://github.com/olegpustovit/agentpack/actions/runs/50260153518)
and Codex `lib/harness/codex/v0.1.2` from
[run 50264816384](https://github.com/olegpustovit/agentpack/actions/runs/50264816384).
Code Mode's installed dylib SHA-256 was
`4dfe373fea742354177636605716e87758892708ece402370a31e39032637fac`. The Go broker
selected the native guest and passed reentrant calls, memory limits,
cancellation and cell isolation. Codex's installed dylib SHA-256 was
`55a626806a44bf25c1b28979949ddb4cc593e5b4e3359bae4591647a793671b9`.
The candidate, published ABI 1.0, four rebuilt intermediate ABIs and forced Go
passed the seven ACP stdio lanes.

When a verified Code Mode guest is present, cells now use it and surface guest
startup failures. The Go host retains its embedded guest for homes without a
native pin.

Claude logout now requires the native auth plan. Codex requires a native
logout decision before clearing synchronized credentials after a terminal exit.

OpenCode `lib/harness/opencode/v0.1.2` published on attempt 2 of
[run 50262416894](https://github.com/olegpustovit/agentpack/actions/runs/50262416894).
The first attempt's macOS arm64 job expired before a runner started it. The
published macOS arm64 dylib passed signature verification, the manifest hash
check and the ABI smoke with SHA-256
`3cd226991d4f4784729b9e4718599a43a656dae700928a4918d6449f0b87f99b`, ABI 1.4 and
caps `0x807f`. The local arm64 product from `5629a91713c383c02474a3d2706aa59b16f98593`
had SHA-256 `22852c34b393c6dfe9d54ba0536cf7d077f3cdfd0108015fa3d9679c1df604ac`.
It installed the release and passed pin discovery. The release façade,
published ABI 1.0 and forced-Go parity fixtures passed. OpenCode now uses the
native grouping decision for child-session tool updates. If that operation is
unavailable, the adapter forwards the original update.

The seven harnesses now use normal pin discovery. The Go-only environment
overrides are gone. Compatibility fixtures exercise an absent library and
selected older published ABIs.

DB `v0.1.1` timed out in strict-launch preflight while taking a second lock on
the project mutation file. `v0.1.2` hit a transient Apple certificate DNS failure.
`v0.1.3` passed all build lanes and the strict-launch regression. Its Linux
parity run then found that the network steering fixture needed to supply the
now-native Antigravity steering capability. DB `v0.1.4` includes that fixture
fix in [run 50268818506](https://github.com/olegpustovit/agentpack/actions/runs/50268818506).
It published on attempt 2 after the first macOS arm64 job expired before a
runner started it. All five build lanes and the Linux native and Go parity
suites passed.

The arm64 product from `63ba5bcb383d7657d4f9abfd6d06fbfb2e5286be` had SHA-256
`6ec7e95ab02bcf2524363e13d921084408f9f98409cddbff00d17515473abbf1`. The verified
DB asset had SHA-256
`0181ebce5c8b9e53e353c2dee74eb248b9d60c9f8d4ae555fe4e001a774f395d`, ABI 1.19
and caps `0x3fffffff`. Pin discovery, both product WAL and replication
self-checks, and both ten-package parity suites passed. The first local suite
found an ACP retry ordering race. The worker now writes the triggering frame
before it schedules deferred retry rows.

DB capture now follows the capability check without a separate implementation
override. The Go backend shares its SQL executor with migrations and migration
policy.

On the shared Mac mini, the Rust release tests passed for PM, Secrets and all
seven harnesses. The build budget script passed for all eleven crates. The
slowest clean median was Secrets at 4.790 s, and the slowest warm median was
0.147 s for PM. After the Go changes, all seven harness packages passed with
the signed release libraries. The Code Mode broker and scoped DB capture,
bootstrap and transaction checks passed. The ACP deferred-row regression passed
100 repetitions. A clean Go product build and `go vet ./...` passed at
`3919e83f547b0ddd05a877ec910e265448f86ba0`.

## Remaining cutover gates

- Phase 5 supports host-only product tags through a committed UI and source-map pin. Tagged staging and publication use the same verified UI, and both Darwin archives supply the resources before the universal app is signed. Complete the hosted snapshot matrix and qualify the signed external-only snapshot and native installers before adding the first production pin.

## PM 0.1.9 linked inventory and resolver cutover

`lib/pm/v0.1.9` points to `52d7cdbef3994664f80184cf905f184de2ac12a3`. The first preflight (`50314214492`) caught path-buffer allocations when tree sorting moved links between records. The replacement reuses a separate source path, and preflight `50314700787` passed on all five targets. Release `50316308272` passed all five native builds and zero-allocation checks, Linux and Windows source qualification, and the installed-pin job. All five published SHA-256 values matched the release manifest, and both macOS signatures verified.

The macOS arm64 product built clean at the tag had SHA-256 `c4dea15ccef1fadddb473828529e52391e44e17ab2a3bc2fe85dcbffb564e914`. `scripts/qualify-product-native.sh` loaded the published dylib with SHA-256 `5cf817b2b1ae9770c667a7c3c0e38ce7034a8185b4888e9f551b31a234d3b780`, ABI 1.31 and capabilities `0x47fdfffff`. Installed discovery, product PM parity, and source parity all passed. Clean and warm PM build medians were 6.026 s and 0.189 s. All eleven crates passed `scripts/rust-budgets.sh`.

The release preserves virtual and real paths as bytes when following contained links, including long Unix link chains. It also handles raw Git refs and tag fields, opaque resolver queue entries, Library snapshots with v1 hashes, and directory-derived names with non-UTF-8 bytes. Equal eligible semantic versions use the first tag in the feed. On the Linux ARM64 reference, five paired 40-iteration samples with the 32 MiB fixture measured 0.446 ms materialization, 5.019 ms cold setup and 0.286 ms warm setup. The benchmark library and the published Linux arm64 asset were byte-for-byte identical. Its SHA-256 was `534467bbe62831af36dc6ef86dcc632ee088484dfe185c97e5c22cc34ed0a5f9`.

The Go host now requires ABI 1.31. It uses PM for package-link and declared-component traversal, Git ref and tag selection and cache identities, archive package-root selection and outbound peer links, and resolver queue, edge and version decisions. The retired Go decision paths and their forced lanes were removed.


## PM 0.1.10 marketplace and document qualification

`lib/pm/v0.1.10` points to `6328f9a067c21bdafbd84d3dda81803d874addc3`.
Preflight [50326434346](https://github.com/olegpustovit/agentpack/actions/runs/50326434346)
and release [50328064450](https://github.com/olegpustovit/agentpack/actions/runs/50328064450)
passed all five native build and warm-allocation lanes. The release also passed
Linux and Windows source qualification and installed-pin validation. All five
SHA-256 digests matched, and both macOS signatures verified.

The clean macOS arm64 product had SHA-256
`3189967a8f83486913a992efc60a54c8917f411199e6225c34296cb4c33ed12e`.
`scripts/qualify-product-native.sh` passed discovery, product PM parity and
source parity with the published dylib, SHA-256
`4a9fd675a8fcf9b2984a57c03d47173bfb2b4dacbc9b29f9602afeca7c20213b`, ABI 1.32,
and capabilities `0x47fdfffff`. All eleven crates passed the build-budget
rerun. PM medians were 6.162 s clean and 0.188 s warm.

The release covers native marketplace provider copying, generated manifests
and MCP files through contained links, raw project directory names, byte-sized
pin and overlay records, and structured manifest and lock diagnostics. Linux
ARM64 medians were 0.509 ms materialization, 5.933 ms cold setup and 0.279 ms
warm setup. The benchmark library matched the published Linux ARM64 asset
with SHA-256 `ab93c9877fc6eda27a043411815ee314ffd4c227958ff487703a373e06ccf6ef`.


## PM 0.1.11 Windows path parity and Go cutover

`lib/pm/v0.1.11` points to `e5be14afdc19b79752eb680018d2a0616273c375`.
Preflight [50333561058](https://github.com/olegpustovit/agentpack/actions/runs/50333561058)
and release [50334985078](https://github.com/olegpustovit/agentpack/actions/runs/50334985078)
passed all five targets. The Windows warm gate exercised every advertised
operation with both ordinary paths and paths containing unpaired UTF-16
surrogates. The Windows Go-to-DLL fixture also verified the package digest
for a name encoded by Go as WTF-8. Linux and Windows source qualification
and installed-pin validation passed. The five release hashes matched and
both macOS signatures verified.

The macOS arm64 product built clean at the tag had SHA-256
`96b6e6a6d623ba49adb3a7ff134f4a68ea4bcf840b5a626dfa5170c03e1e472b`.
`scripts/qualify-product-native.sh` passed installed discovery, product PM
parity, and source parity with SHA-256
`cf1c277a1c997d71d45144ee835c875dddda50b5d3f273482b3ba064c1ec9141`, ABI 1.33,
and caps `0x47fdfffff`. The Linux ARM64 benchmark asset matched the
published SHA-256 `82c580c0ea845327f6a92c7b196025be31936e20121b844d113a5f7092bed3ce`.

The Go cutover at `5d48e58c` requires PM ABI 1.33 for package operations. It
removes the alternative Go package normalization, marketplace file copying,
TOML decoding, lock-pin validation, and staging-overlay decisions, including
the separate launch pin validator and the forced-Go switch and lanes. The Go
host supplies marketplace provider order and promotes the completed scratch
directory. Differential test fixtures retain their Go reference implementations.

Hosted cutover qualification [50340506056](https://github.com/olegpustovit/agentpack/actions/runs/50340506056) passed all five targets. The cutover also passed a local Go build, `go vet ./...`, Windows amd64 cross-vet of the affected packages, the cache, resolver, Git, staging, sync, lockfile,
manifest and harness suites, and the Cargo ABI, packaged archive and installed
product tests. The Linux ARM64 cutover medians were 0.532 ms materialization,
7.841 ms cold setup and 0.313 ms warm setup. All eleven crates passed the
build-budget gate, with PM at 9.139 s clean and 0.193 s warm. Earlier runs
on the loaded Mac exceeded the clean limit for PM and Secrets.

## Signed Rust host candidate, December 18, 2026

Release workflow run **50321169548** qualified `dev2-wp15` at
`cde77de39be95becd8c7ec18406062cc2c37a475`, which includes the `24d27338` dev2 checkpoint.
The owner dispatched `rust-release` with `sign_snapshot=true`. It used standalone UI run
`49238952502`, UI SHA-256 `7a45ae31b2d6d6d12589679beb56824add4719d2243848f90bc725d054c4fb26`, and these published library versions.

| Library | Version | Library | Version |
| --- | --- | --- | --- |
| PM | 0.1.9 | Agy | 0.1.2 |
| DB | 0.1.4 | Claude | 0.1.2 |
| Secrets | 0.1.2 | Codex | 0.1.2 |
| Code Mode | 0.1.1 | Cursor | 0.1.2 |
| Grok | 0.1.2 | OMP | 0.1.1 |
| OpenCode | 0.1.2 | | |

| Target | Runner | Job | Result |
| --- | --- | ---: | --- |
| Linux amd64 | ubuntu-24.04 | 155224562451 | Passed |
| Linux arm64 | ubuntu-24.04-arm | 155224562574 | Passed |
| macOS amd64 | macos-26-intel | 155224562515 | Passed, signed |
| macOS arm64 | macos-26 | 155224562474 | Passed, signed |
| Windows amd64 | windows-latest | 155224562463 | Passed |

Each runner checked the archive for Go build metadata, installed twice, checked the exact
`ap --version` and eleven ABI and SHA-256 pins, exchanged state through WAL, and served the
pinned UI from the managed gateway. Both macOS jobs also verified Developer ID, hardened
runtime and the secure timestamp on the installed host and all eleven dylibs. Assembly job
`155235105118` uploaded artifact `17238454356` with all five archives, both installers and
`checksums.txt`. This was an artifact-only workflow dispatch.

Run `50320280586` failed the Windows archive tests because the UI pointer was written with
CRLF. The successful run used a canonical LF pointer on Windows and the other four runners.

## Signed universal macOS cutover snapshot

The owner dispatched `host-snapshot` with `sign_snapshot=true` and
`rust_candidate_run_id=50321169548`. Run **50331652258** on `dev2-cutover` at
`599105186b688ad471b1820060ddb38dcb407418` reused the signed Darwin archives from
the five-target candidate. Job `155260609536` ran on `macos-26-intel` in 250 seconds.

Apple accepted the DMG for notarization and the runner stapled and validated the ticket.
On the read-only mount it checked both architectures of the desktop shell, host, libraries
and Sparkle, verified the Developer ID signatures, then ran the bundled Rust host. The
smoke checked the eleven library pins, exchanged state through WAL, and served the pinned UI.
Artifact `17243570267` has archive SHA-256
`c2132515ffd11b2c370b12462c5eacd1b290257d22096910888655f2c75c25b2`. The unsigned
universal DMG also passed the mounted-app smoke locally on macOS arm64 in 71.11 seconds.

Run `50322862492` lost the macOS ARM runner before that archive lane started. Run
`50326649668` exposed UI data in the app code directory. The successful layout keeps UI
data in Resources and universal libraries in Frameworks. It also checks the served UI
against the pinned archive on the read-only mount. Runs `50328610977` and `50330078080`
were canceled while queued.

## Sparkle appcast snapshot

Run **50333119073**, attempt 2, generated an appcast from the stapled Rust host DMG
on `macos-26-intel` (job `155269075710`, workflow revision `ce5da1eb`). Sparkle
verified both the enclosure signature and the signed feed with the configured release key.
The downloaded artifact `17243952774` contains the DMG and an appcast with a
`snapshot.invalid` enclosure URL and the matching 38,690,444-byte length. The
appcast SHA-256 is `d9909a4006b2c16fb3e4773dac6036388cc1931888deedce13ad2dedb9078c4c`.
The DMG SHA-256 is `2ab76a318b0b7c12c932069f3aaef5c8f062b9d0cd25bdef876635da8154cf2a`.
The first attempt stopped during Developer ID timestamping. The successful attempt
produced workflow artifacts and skipped the release publication job.

## Rolling Rust host upgrade

`TestRustRollingUpgradeGoParity` ran the Go peer handlers and a Cargo-built Rust gateway
over loopback on macOS arm64 with isolated homes and a local mesh identity fixture. Both
peers converged on synthetic sign-in revisions and payloads, owned session rows, and Library
captures. The Rust CLI switched Main from Go. The old Main stopped acting at epoch 1 before
it received epoch 2, and both stores saw archive ownership follow the separate readiness step
for an empty archive. The older peer fixture returned a router 404 for the project artifacts
read. The browser API test consumed that recorded response and mapped it to `Needs update`.

The live recorder passed in 2.49 seconds. The Go-free `recorded_gateway_rolling_upgrade`
passed in 1.08–1.69 seconds across three runs. All nine browser API tests and the UI type
check passed. The fixture uses synthetic sign-ins and an empty archive.

## Staged cutover gate

The release gate includes dev2 checkpoint `cd114a0b`. The frozen inventory validates
738 entries and has replay registrations and recordings for all 121 Go scenarios.
All parity rows and the Windows frozen-staging requirement clear the product gate.
Both Windows parity dispatches run committed recordings with Go absent from PATH.

An owner can dispatch `host-snapshot` with `build_snapshot_libraries=true` to
qualify a host and independent libraries from the same commit. The Linux ARM64
lane also measures the three setup budgets against these candidate libraries.
Product release builds select the independently published pins in
`scripts/release-library-tags.txt`. Refresh those pins before tagging a product
release from the cutover. For example, the published Antigravity pin
`lib/harness/agy/v0.1.2` exposes ABI 1.4 and omits the native rule operation used
by the Rust host. The source-built snapshot uses ABI 1.7.

The macOS ARM64 archive from `make artifact ui-smoke` at `f2961440` had
SHA-256 `01b841d1c081fc345ba400d4431a155d4745bf9f408fe6987f10e309dac1f90d`.
Both installer paths, the manifest's eleven SHA-256 and ABI pins, the version,
a WAL state exchange, and the managed gateway's UI passed. The local browser
suite against the Rust host passed 372 checks across three shards and the timing
project, with seven project-specific skips. Lint and typecheck passed. All 534 UI
unit tests passed. The 14.50 s and 15.96 s runs exceeded the 10 s budget on the
shared Mac.

The local Go-free host suite used Cargo-built binaries, the `cargo t` runner,
24-name shards, and installed DB pins for the two replication unit tests. The
first complete run reported 582 passes and one cold Library extract timeout.
The extract replay passed on a focused rerun in 1.99 s, including a 1.157 s apply
against the 1.5 s request limit. The second full run reported 579 passes and
four failures. First Git install and GitHub feature-worktree startup passed on
focused reruns. Limits passed in 1.88 s on its focused rerun. The extract replay
hit its request timeout again in the shards. All cases passed across these runs,
with no all-green full run on the shared Mac and no change to the test deadlines.

The Linux ARM64 candidate in run `50477157987` passed archive, installer, WAL,
and UI qualification. Its five-sample setup medians were 0.073838 ms materialization,
6.421044 ms cold Codex setup, and 0.103066 ms warm Codex setup. The benchmark
used 40 iterations per sample and a 32 MiB ignored history fixture. The original
job misread the libtest prefix on the first result. Commit `7a30c742` fixes that
parser and preserves the 1 ms, 20 ms, and 1 ms limits.

The signed snapshot at `7a30c742` passed all five archive qualification jobs
and assembled the release candidate in run `50479406787` (artifact
`17307331235`). The corrected Linux ARM64 job reported 0.102559 ms
materialization, 7.669443 ms cold setup, and 0.145445 ms warm setup. Both macOS
archive jobs verified Developer ID signatures and hardened runtime. The same
run notarized and stapled the universal macOS DMG, smoke-tested it, and verified
the signed Sparkle appcast. The DMG and appcast are in snapshot artifact
`17306574419`. The publish job was skipped.

Windows launcher, frozen staging, and process-control replays passed in run
`50479006341` with Go absent from PATH. The separate Windows gateway run
`50479910617` exposed elevated-owner failures during cold startup and scheduled
operations. Commit `a0788884` limits default-owner acceptance to SQLite sidecars
with the current user's inherited private DACL. All eleven cases passed in
0.03–0.84 s on the Windows rerun `50480868130`. The Windows GNU compile check
also passed with the `windows-scheduler-replay` feature. The signed source snapshot
at the same commit passed all five archive qualification jobs in run
`50481175135`. The assembled candidate is artifact `17308835512`. Artifact
`17308123588` contains the notarized and stapled universal macOS DMG and the
verified Sparkle appcast. The publish job was skipped. The final Linux ARM64
medians were 0.102982 ms materialization, 8.384126 ms cold setup, and 0.143363 ms
warm setup.
