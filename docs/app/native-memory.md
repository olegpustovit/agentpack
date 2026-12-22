# macOS native app memory

Measurements use the Mac mini on macOS 27.0.1 with the release counting build, a 1200×800 point window at 2× (2400×1600 pixels) and an isolated fixture home. The comparison starts at agentpack `4eac4975d` with pxui `40ce8a86`. The measured follow-up was based on agentpack `a40ccc908` and pinned pxui `752e18fe`. It starts the app’s image worker on its first preview or attachment request. A local attachment leaves the gateway client unopened.

| Metric | Baseline sample | Follow-up sample | Budget |
| --- | ---: | ---: | --- |
| 30-session Build list RSS | 97.9 MiB | 85.7 MiB | ≤45 MiB |
| 30-session Build list physical footprint | 69.1 MiB | 61.6 MiB |  |
| 10,000-row chat RSS | 104.0 MiB | 89.6 MiB | ≤80 MiB |
| 10,000-row chat physical footprint | 72.1 MiB | 64.7 MiB |  |
| 600 s desktop peak sampled RSS | 91.03 MiB | 87.19 MiB | ≤45 MiB idle RSS |
| 600 s desktop CPU including startup | 0.128% | 0.103% | <0.2% |
| 136-image combined cache peak | 32.00 MiB | 32.00 MiB | ≤64 MiB |
| 136-image workload peak sampled RSS | 160.30 MiB | 146.75 MiB |  |

Two adjacent repeats at 2× left both RSS budgets unmet. Across all three measurements, Build-list RSS was 97.9–99.5 MiB on the baseline and 85.7–98.1 MiB on the follow-up. Chat RSS was 91.0–104.1 MiB and 89.6–102.3 MiB. Build-list physical footprint was 69.0–69.1 MiB and 61.6–67.5 MiB. Chat footprint was 72.1–72.4 MiB and 64.7–71.0 MiB. The RSS ranges overlap.

The desktop run opens the real event loop on the Build list with `--fixtures agentpack://sessions`. RSS and process CPU are sampled with `ps -o rss=,time= -p PID` at approximately five-second intervals. Total CPU is from `wait4` over 600 seconds. The simulated idle workload separately checks zero frames and allocations and proves that a worker wakes the window. The desktop fixture does not start the gateway runtime. The lazy worker change is covered by the clipboard and loopback preview cases.

The earlier startup-inclusive run reproduced the CPU overage at 0.224%. It spent 1.04 CPU seconds in its first 5.2 wall seconds. The remaining interval averaged 0.051% CPU. The rebased runs spent 0.33 and 0.31 CPU seconds in their first samples and averaged 0.074% and 0.052% after those samples. This timing includes Cocoa and Metal startup and varies with the state of the shared host.

The initial 1× run of the same baseline measured 98.1 MiB Build-list RSS and 91.3 MiB chat RSS, with 42.7 and 46.5 MiB physical footprint. Its desktop run used 0.129% CPU. The display changed before the final build and the baseline was repeated at 2× for the table.

## Reproduce the release probe

Use the Mac mini at 2× and point `AGENTPACK_HOME` at a temporary fixture home. Build the matching executable and dylib with `make APP_PROFILE=release COUNTING=1 APP_FEATURES=fixtures app-build`. Run `--performance-memory`, `--performance-long-chat` and `--performance-image-cache` against that pair. The image scenario serves PNGs on loopback and exercises production decoding, worker delivery and GPU eviction. It reports sampled RSS alongside decoded and GPU cache bytes.

## Residency attribution

The app reports `proc_pid_rusage` RSS, the app and library counting allocators, and renderer resource sizes. Set `AGENTPACK_APP_MEMORY_PROBE_WAIT=1` on `--performance-memory`, `--performance-long-chat` or `--performance-image-cache` to hold the process at its report. Use `vmmap -wide -noCoalesce PID` and `footprint -v -w -f bytes --pid PID` and then release its stdin. An in-process `TASK_VM_INFO` diagnostic records internal resident and external file-backed bytes at the same sample as RSS.

| Category (MiB) | Build list baseline → revised | 10,000-row chat baseline → revised |
| --- | ---: | ---: |
| Kernel internal resident | 29.08 → 16.84 | 33.83 → 20.12 |
| Kernel external file-backed resident | 68.78 → 68.80 | 69.47 → 69.48 |
| Kernel compressed | 1.77 → 6.58 | 0.00 → 6.30 |
| Kernel graphics footprint ledger | 6.58 → 6.59 | 6.70 → 6.70 |
| App counting allocator live | 0.61 → 0.61 | 2.16 → 2.16 |
| pxui counting allocator live | 2.80 → 2.80 | 6.81 → 6.81 |
| CPU glyph atlas | 0.25 → 0.25 | 0.25 → 0.25 |
| GPU atlas texels | 2.00 → 2.00 | 2.00 → 2.00 |
| Configured drawable texels | 29.30 → 29.30 | 29.30 → 29.30 |
| App `__TEXT` resident | 3.69 → 3.70 | 4.05 → 4.08 |
| libpxui `__TEXT` resident | 3.31 → 3.31 | 3.62 → 3.62 |
| App `__DATA` and `__DATA_CONST` charged | 0.38 → 0.38 | 0.38 → 0.38 |
| libpxui `__DATA` and `__DATA_CONST` charged | 0.22 → 0.22 | 0.22 → 0.22 |
| System `__TEXT` shared regions (vmmap) | 175.85 → 188.34 | 151.77 → 194.86 |
| System `__DATA` shared regions (vmmap) | 23.86 → 23.85 | 23.23 → 24.66 |
| IOSurface charged | 29.81 → 29.81 | 29.81 → 29.81 |
| Metal IOAccelerator graphics charged | 3.41 → 3.42 | 5.83 → 3.53 |
| Native Malloc Small charged | 20.55 → 12.53 | 22.33 → 15.14 |
| Stack charged | 0.56 → 0.58 | 0.55 → 0.56 |
| Mapped system fonts resident | 0.62 → 0.62 | 0.62 → 0.62 |

The macOS control runs used a bare AppKit window at 1× with the same logical dimensions, then a CAMetalLayer with two BGRA8 drawables and two clear passes. AppKit alone used 75.1–76.3 MiB RSS and 15.5–15.8 MiB physical footprint. With Metal it used 78.4–81.6 MiB RSS and 28.5–31.6 MiB physical footprint. The kernel attributed 61.2 and 61.8 MiB of RSS to file-backed pages in the instrumented controls. The control bypasses Agentpack, SDL, pxui, fonts added by the app and transcript data. The 45 MiB budget was already exceeded by the bare window in both samples.

The settled Rust allocation totals were identical at each matching screen. The external resident ledger changed little. Internal RSS and compression changed between the sampled processes. The GPU tests quantify the scratch reduction independently of those process-level changes.

The shared dyld cache causes `vmmap`'s system framework regions to report resident pages shared by multiple processes. The window’s RSS has a separate kernel ledger. The individual shared region sizes give examples of what is mapped and cannot be added to recreate RSS. The same applies to the renderer atlas counter and the graphics categories in `footprint`. Native dirty charges include compressed pages.

The two drawables are the minimum accepted by CAMetalLayer, and the 2× app probes used 29.30 MiB of configured drawable texels and no retained canvas. The app embedded one 752 KiB Source Sans 3 collection, which Ui creation still copied into the font service at the measured revision. The separately mapped fonts in the idle process are Apple’s SFNS and Helvetica. A trial of `malloc_zone_pressure_relief` released zero bytes from the idle sample. The glyph atlases on this Apple Silicon Mac are shared Metal textures. Clearing them in 128 KiB row groups removes the atlas-sized Rust zero buffer. The native regression measured 135,330 peak mask setup bytes and 131,819 color setup bytes and verified the cleared texels through the partial tail rows. The atlas dimensions and GPU texel bytes are unchanged. Private Metal textures are a separate transfer path with at most 1 MiB of retained scratch and the existing 4 MiB transfer chunks.


## Verification

`cargo t` passed separately for `app_core`, `app_ui` and `app_bin`. `scripts/check-app-deps.sh` and `cargo run -p gate -- all` in pxui passed. The full `make app-perf` recipe exited 2. All 77 warm allocation reports were zero. The only timing failure was fixture chat streaming, with 21.108 ms work-wall p99 against 8 ms. In adjacent repeats, the baseline exceeded the build-CPU ceiling twice. The follow-up passed once and exceeded the build and frame CPU ceilings once. The image-cache scenario delivered 136 previews and rendered 100 warm frames with zero allocations.

## Borrowed Source Sans 3

The font-borrow follow-up uses `UiDesc::static_fonts` from pxui ABI 2.32 to keep the 770,104-byte embedded Source Sans 3 collection in the executable’s backing storage. The existing regular and semibold layout test still passes after the change. The gallery and iOS spike use libpxui’s bundled Pragmasevka and no longer embed another copy.

Five adjacent pairs per density compared release counting builds of `a8910ebca` and this branch in fresh fixture homes on the same Mac mini. Both used the same probe density switch. Run `--performance-memory` at 2×, or set `AGENTPACK_APP_MEMORY_PROBE_1X=1` to use a 1200×800 drawable at 1×. The probe verifies 30 Build rows and zero idle frames and allocations. Pair order alternated, and the 1-minute host load was recorded before and after each process.

| Density | Baseline RSS | Borrowed RSS | Median paired RSS change | Median paired footprint change | 1-minute load |
| --- | ---: | ---: | ---: | ---: | ---: |
| 1× | 88.7–98.3 MiB | 96.8–97.8 MiB | −1.1 MiB | −0.9 MiB | 8.89–9.32 |
| 2× | 97.8–98.2 MiB | 96.7–96.9 MiB | −1.2 MiB | −1.0 MiB | 8.50–8.98 |

The first 1× baseline sample was the low outlier at 88.7 MiB. All samples exceeded the 45 MiB RSS ceiling. The pxui allocator held 770,112 fewer live bytes in every pair at both densities. The app allocator held 641,789 bytes in every sample. `--performance-build-history` and `--performance-session-list` each passed with 100 warm frames and zero allocations. The simulated idle probe also passed with zero frames and allocations and verified that a worker woke the window.
