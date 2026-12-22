# Agentpack links on Linux

Install the native executable and its matching pxui library from the same Linux release. Make `agentpack-app` available on the desktop session’s `PATH`, or put its absolute path on the desktop file’s `Exec` line and keep the `%u` argument.

From the source checkout, register the desktop entry for this account.

```sh
applications_dir="${XDG_DATA_HOME:-$HOME/.local/share}/applications"
install -Dm644 linux/space.microapps.agentpack.desktop "$applications_dir/space.microapps.agentpack.desktop"
xdg-mime default space.microapps.agentpack.desktop x-scheme-handler/agentpack
```

Open an `agentpack://sessions/NODE/SESSION` link to launch a native window at that chat. Sign in to your gateway if prompted. The same link can be passed directly to `agentpack-app`.
