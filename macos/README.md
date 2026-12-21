# Agentpack for macOS

The native app targets Apple Silicon Macs running macOS 15 or later. The disk image includes the Rust app, the shared pxui library, Sparkle, and the matching Rust host and its pinned libraries. See [the release guide](RELEASING.md) to build the image.

```text
Agentpack.app/Contents/
  Info.plist
  MacOS/Agentpack
  MacOS/ap
  Frameworks/libpxui.2.dylib
  Frameworks/Sparkle.framework/
  Frameworks/libap_<library>.dylib
  Resources/agentpack-libs/<library>/<version>/
  Resources/release-manifest.json
  Library/LaunchAgents/space.microapps.agentpack.desktop.gateway.plist
```

Drag Agentpack to Applications before opening it. The app checks for a running local gateway using its bundled `ap gateway desktop-url`. A running CLI-managed gateway opens directly. Otherwise, **Start Gateway** registers the app’s per-user LaunchAgent. If macOS requests approval, enable Agentpack in Login Items, then return to the app. The window displays the gateway’s own claim or sign-in page. On upgrade, the app refreshes its own LaunchAgent registration for the new bundled executable. Provider links open in the default browser. Use **Gateway → Reconnect** if the gateway changes address while the window is open.

Quit leaves the gateway running. **Gateway → Remove Gateway Login Service** unregisters the app’s LaunchAgent. A separately managed CLI gateway can still be controlled using the CLI. Finder launches and the login service use the user’s default Agentpack data directory unless both inherit the same `AGENTPACK_HOME` or `XDG_DATA_HOME` from the login environment.

Run `macos/check.sh` to check the plists and native ARM64 binaries. On a clean macOS account, launch a packaged app, start the gateway, and confirm the claim screen appears. Try an external provider link, quit and relaunch the app, then remove the login service from the Gateway menu. Repeat with a CLI gateway already running to confirm the app reuses its loopback endpoint.
