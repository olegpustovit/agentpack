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

## Focused AppKit window control on December 22, 2026

The Mac mini ran macOS 27.0.1 (26A434). The window was 1200×800 at 1×. The reference screen did not supply a 2× drawable during these runs. The baseline was Agentpack `757fa5f6` with pxui `4190d598`. The paired comparison used Agentpack `a1fc905c` with pxui `37d5620a`. Final pxui `124addce` also releases a texture if its first upload fails. Both were counting release builds. The session list and 10,000-row chat used synthetic data. Each process had a temporary home. Sample order alternated for three before-and-after pairs.

| Metric | Baseline median (range) | Revised median (range) | Budget |
| --- | ---: | ---: | ---: |
| Idle list RSS, MiB | 93.3 (88.6–93.6) | 93.8 (93.2–93.9) | ≤45 |
| 10,000-row RSS, MiB | 89.7 (88.9–98.3) | 90.5 (86.1–98.2) | ≤80 |
| 10,000-row build CPU p99, ms | 0.697 (0.511–0.768) | 0.587 (0.536–0.611) | <1.5 |
| 10,000-row frame CPU p99, ms | 1.199 (1.019–1.333) | 1.043 (1.032–1.123) | <2.5 |
| 10,000-row work wall p99, ms | 3.656 (2.536–12.925) | 4.650 (4.389–4.858) | <8 in current probe |
| 10,000-row full wall p99, ms | 16.790 (16.496–31.120) | 19.146 (14.911–26.375) | <8 in plan |
| Cold first snapshot paint, ms | 295.325 (212.390–394.564) | 387.581 (182.526–714.892) | ≤120 |
| Cold live loopback paint, ms | 217.686 (201.272–548.699) | 256.983 (247.268–456.597) | ≤300 |
| Terminal parse, MB/s | 94.1 (72.4–137.5) | 99.3 (74.8–140.9) | ≥50 |

Every paired list, chat, and terminal run reported zero warm allocations. The list also presented zero measured idle frames. Full wall includes drawable acquisition. Snapshot cold start failed in all pairs, and live cold start failed in one of three runs of each build. Terminal work wall exceeded 8 ms in one baseline run and passed in all three revised runs. Timing varied across runs on the shared machine. The revised `make app-perf` exited 2 after 80 frame reports with zero allocations. It failed on both RSS limits, first snapshot paint at 151.461 ms, and fixture long-chat-stream build CPU p99 at 1.556 ms. On that run live cold paint took 129.270 ms and the terminal parsed 169.5 MB/s.

These are the separate runs held for `vmmap -summary`, `vmmap -wide -noCoalesce`, `footprint -w -f bytes`, and `heap -z -s`. All values are MiB. Footprint categories report dirty charges, including any compressed charge shown separately as swapped. The tools sampled the held process after its own report, so the numbers can move. The rows overlap. For example, atlas textures contribute to graphics, Rust allocations contribute to malloc, and the shared mappings include pages resident due to other processes.

| Category | Empty AppKit + Metal | Empty SDL + Metal | Idle list, baseline → final | 10,000-row chat, baseline → final |
| --- | ---: | ---: | ---: | ---: |
| Process RSS | 79.34 | 83.38 | 85.6 → 89.9 | 94.8 → 82.6 |
| Process physical footprint | 28.00 | 32.99 | 33.8 → 33.8 | 38.3 → 37.7 |
| System library text resident in vmmap | 192.67 | 153.79 | 158.79 → 195.49 | 198.10 → 195.89 |
| Agentpack executable text resident | 0 | 0 | 3.48 → 3.50 | 3.92 → 3.94 |
| libpxui text resident | 0 | 0 | 3.31 → 3.31 | 3.59 → 3.59 |
| IOSurface charged | 7.47 | 7.47 | 7.47 → 7.47 | 7.47 → 7.47 |
| IOAccelerator graphics charged | 0.64 | 0.64 | 3.41 → 3.41 | 3.53 → 3.53 |
| GPU atlas texels | 0 | 0 | 2.00 → 2.00 | 2.00 → 2.00 |
| CPU atlas texels | 0 | 0 | 0.125 → 0.125 | 0.125 → 0.125 |
| System fonts mapped and resident | 1.08 | 1.14 | 0.625 → 0.625 | 0.625 → 0.625 |
| Stack resident in vmmap | 0.23 | 0.19 | 0.33 → 0.33 | 0.25 → 0.25 |
| Malloc Small charged | 8.39 | 12.11 | 11.06 → 11.19 | 14.17 → 13.72 |
| Live blocks across malloc zones | 4.89 | 8.37 | 8.54 → 8.54 | 14.63 → 14.50 |
| App Rust live allocations | 0 | 0 | 0.61 → 0.61 | 2.16 → 2.16 |
| pxui Rust live allocations | 0 | 0 | 1.96 → 1.96 | 6.15 → 6.15 |

The focused regular AppKit window measured **79.34–83.84 MiB RSS** without SDL, Agentpack, or pxui. The accessory AppKit/Metal control measured **47.72–51.42 MiB** and uses a different activation and focus configuration. The regular control measures the floor observed for Agentpack's window configuration on this machine. A 2× accessory sample measured 48.03 MiB RSS and 56.24 MiB physical footprint. That sample shows the surface cost at higher density. It cannot establish the 2× regular-window RSS. The SDL and regular AppKit controls overlapped, so the experiment cannot assign their RSS difference to SDL.

Agentpack already uses the two-drawable direct path on macOS, with no retained canvas. Both app samples allocated 7.32 MiB for those drawable texels. The embedded Source Sans 3 collection already borrows its process-lifetime bytes. The two fixes leave the measured fixtures' allocator totals unchanged. The list fixture has no authenticated runtime, and the chat fits in its primary atlas. A real gateway connection now waits for chat selection to fork the text service, including its receiving cache. In three fresh counting processes, constructing that service on the app’s actual font descriptor raised live Rust allocation by 2.92 MiB, RSS by 0.25–0.30 MiB, and physical footprint by 0.11–0.16 MiB. The secondary-page regression saved 1.00 MiB in CPU atlas backing and still presented the same glyphs with zero warm allocations. The paired fixture RSS did not show a repeatable reduction. Both RSS budgets remain unmet, and the measurement method and limits are unchanged.

Build both revisions with `make APP_PROFILE=release COUNTING=1 APP_FEATURES=fixtures app-build`. Set `AGENTPACK_APP_MEMORY_PROBE_WAIT=1` when running `--performance-memory` or `--performance-long-chat`. For the empty window, build and run the [AppKit control](native-memory-control.m). Its `metal` argument presents two clear passes and uses the same `proc_pid_rusage` RSS field as Agentpack. Run the profilers against its PID before pressing Enter.

~~~sh
clang -fobjc-arc -framework AppKit -framework Metal -framework QuartzCore \
    docs/app/native-memory-control.m -o "$CARGO_TARGET_DIR/native-memory-control"
"$CARGO_TARGET_DIR/native-memory-control" metal
~~~

The Linux integration script reported exit 0 for `app_core`, `app_ui`, and `app_bin`. The two secondary-atlas tests passed on Vulkan, and the atlas suite passed three tests on Metal without skips. The secondary-page regression failed against the original renderer when the CPU mirror grew from 3 MiB to 4 MiB during upload. The pxui dependency and ABI gates passed at ABI 2.36.

The 600-second idle check, 2× regular-window attribution, and iOS before-and-after run remain open. On an isolated booted simulator, use the same release counting build for each revision and run the existing RSS and frame workload.

~~~sh
CARGO_BUILD_JOBS=6 CARGO_TARGET_DIR="$PWD/rustlibs/target-ios-memory" \
    python3 ios/ios.py run --device simulator --bundle-id space.microapps.agentpack.memoryprobe \
    --profile release --counting -- --performance-long-chat
~~~
