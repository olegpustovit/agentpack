# Agentpack for macOS

The desktop shell targets Apple Silicon Macs running macOS 13 or later. Run `macos/build-shell.sh OUTPUT` with an Xcode toolchain that provides Swift 6 to build the ARM64 executable. Package it with the matching Rust host, pinned libraries, and standalone UI.

```text
Agentpack.app/Contents/
  Info.plist
  MacOS/Agentpack
  MacOS/ap
  Frameworks/libap_<library>.dylib
  Resources/agentpack-libs/<library>/<version>/
  Resources/release-manifest.json
  Resources/ui.current
  Resources/ui/<hash>/
  Library/LaunchAgents/space.microapps.agentpack.desktop.gateway.plist
```

Drag Agentpack to Applications before opening it. The app checks for a running local gateway using its bundled `ap gateway desktop-url`. A running CLI-managed gateway opens directly. Otherwise, **Start Gateway** registers the app’s per-user LaunchAgent. If macOS requests approval, enable Agentpack in Login Items, then return to the app. The window displays the gateway’s own claim or sign-in page. On upgrade, the app refreshes its own LaunchAgent registration for the new bundled executable. Provider links open in the default browser. Use **Gateway → Reconnect** if the gateway changes address while the window is open.

Quit leaves the gateway running. **Gateway → Remove Gateway Login Service** unregisters the app’s LaunchAgent. A separately managed CLI gateway can still be controlled using the CLI. Finder launches and the login service use the user’s default Agentpack data directory unless both inherit the same `AGENTPACK_HOME` or `XDG_DATA_HOME` from the login environment.

Run `macos/check.sh` to check the plists, origin rules, and both executable architectures. On a clean macOS account, launch a packaged app, start the gateway, and confirm the normal claim screen appears. Try an external provider link, quit and relaunch the app, then remove the login service from the Gateway menu. Repeat with a CLI gateway already running to confirm the app reuses its loopback endpoint without registering its own service.
