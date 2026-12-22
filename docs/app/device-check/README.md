# Native device check on December 22, 2026

The Mac mini ran Agentpack from the `app/device-check` checkout at baseline `52c80460b`, with pxui pinned at `97db22db` and Xcode 27.3 (27C47). The run used a dedicated iPhone 16 Pro simulator on iOS 18.6 (22G86), a synthetic email account, and a fixture gateway bound to `127.0.0.1:0`. Only temporary local ad hoc signatures were used.

## Results

| Check | Result and evidence |
|---|---|
| macOS build and launch | Pass. `bash macos/check.sh` exited 0. The unsigned image passed bundled host version, SQLite state, pinned libraries, and loopback gateway verification. The mounted bundle printed `APP_SMOKE_OK` on an ordinary start and with a cold session URL argument. A normal run stayed alive against the isolated gateway configuration. |
| macOS sign-in, chat, streaming, scrolling, selection, and copying | Blocked at the native UI. `AXIsProcessTrusted()` and `CGPreflightScreenCaptureAccess()` both returned false for remote automation. The synthetic account signed in through the gateway API and replayed fixture history contained 35 events and three agent message chunks. Live follow-up streaming in the full replay did not produce an agent chunk before the timeout. |
| macOS terminal | Gateway PTY pass. The WebSocket accepted 34 × 100 and `stty size` agreed. `vim -Nu NONE -i NONE -n` entered and left the alternate screen and accepted text. `top -l 1 -n 1` produced a sample. Native wheel scrollback and interactive window resizing remain blocked by Accessibility. |
| macOS links and quit/relaunch | The cold URL argument painted. LaunchServices delivery and warm navigation remain unverified. Draft flush/restore and offline prompt restart/retry passed their Rust tests. Quitting with an actual draft and pending send remains blocked at the UI. |
| iOS static build and sign-in | Pass for build, installation, launch, and reachability of the [sign-in form](ios-sign-in-fields.jpg). The cropped image omits the host label. Before the fix, the Simulator logged Keychain error `-34018` and the app displayed “Couldn’t read your gateway sign-in.” After linking the Simulator entitlements, the standard build displayed the account form. Submitting the form and opening a live chat through the app remain blocked. |
| iOS keyboard, accessory keys, back gesture, and background | The tests for literal email input, Done, and compact edge-back passed. Actual keyboard, terminal keys, and swiping remain blocked because Xcode requires CoreSimulator 1215.3.0 and the Mac has 1174.21.0. The app returned to the foreground with the same PID. Duplicate-send protection passed the offline Rust replay and the fixture gateway stored one queued item for two submissions with the same idempotency key. A native send across backgrounding remains unverified. |
| iOS links and simulated push | A cold URL argument printed `APP_SMOKE_OK`. Warm and cold `simctl openurl` both displayed the OS confirmation, including the [cold prompt](ios-cold-link-prompt.jpg). `simctl push` accepted the fixture with the app running and terminated. Confirmation taps, push taps, and destination selection remain unverified. |
| iOS counting probe | 182 frames, with 82 warm-up and 100 measured, and zero measured allocations. Build CPU p99 0.650 ms, frame CPU p99 1.189 ms, and wall p99 1.204 ms. **The gate failed** at 111.3 MiB RSS against 80 MiB and the CLI returned 1. An earlier run measured 124.4 MiB RSS. The cap was kept. |
| Packaging checks | `bash macos/check.sh`, unsigned `make dmg`, `python3 -B ios/test_ios.py` (18 tests), and `make ios-build IOS_DEVICE=simulator` passed. The full `app_core` library suite passed 111 tests. |

## Commands and fixture inputs

Run from the dedicated Mac checkout. `SIM_ID` must identify a simulator created for the run, and `APP_LINK` must target a session from the loopback fixture.

~~~sh
export CARGO_TARGET_DIR=/Users/snowbear/projects/tmp/ap-native-target-device
export CARGO_BUILD_JOBS=6
bash macos/check.sh
make dmg MACOS_DMG_MODE=--unsigned VERSION=0.1.0 MACOS_ARCHIVES="$CARGO_TARGET_DIR/archives" MACOS_DMG_DIR="$CARGO_TARGET_DIR/dmg"
python3 -B ios/test_ios.py
make ios-build IOS_DEVICE=simulator
python3 -B ios/ios.py run --device "$SIM_ID" --bundle-id invalid.agentpack.devicecheck.counting --counting -- --performance-long-chat
simctl openurl "$SIM_ID" "$APP_LINK"
simctl push "$SIM_ID" space.microapps.agentpack "$CARGO_TARGET_DIR/fixture.apns"
(cd rustlibs && cargo test --locked -p app_core --lib)
~~~

Use the installed CoreSimulator `simctl` at `/Library/Developer/PrivateFrameworks/CoreSimulator.framework/Versions/A/Resources/bin/simctl` if the selected Xcode cannot access the device. Install the app only on the dedicated simulator. Capture evidence with `simctl io "$SIM_ID" screenshot` and pass an output path inside the build directory.

The fixture used `ap-host serve-browser 127.0.0.1:0` with an isolated home, disabled active probes, a nonexistent Tailscale socket, and `AGENTPACK_TEST_ACP=2` against `testdata/acp/full.jsonl`. For the DMG, the provided fixture Code Mode dylib lacked `libap_codemode_guest_open`. The replacement came from the checkout’s `codemode/qualification` AOT producer and `codemode/runtime`. The archive used the real local hashes for all macOS libraries and generated Code Mode notices. Non-macOS entries in the temporary manifest were shape-only fixtures and were never packaged for those platforms.

The owner can complete the Mac UI flows with Accessibility and Screen Recording access, and iOS Simulator input with a compatible CoreSimulator installation. A physical iPhone and Apple signing or APNs credentials are needed to qualify TestFlight, real APNs delivery, and phone RSS. Signed, notarized Mac and Sparkle update qualification needs Apple release credentials.
