# Agentpack links on Linux

Install the native executable and its matching pxui library from the same Linux release. The release notes include a command to register links for the app installed under `$HOME/.local/share/agentpack-app`.

When installing from a source checkout, register the desktop entry for this account. Its `Exec` line assumes the desktop session can already find `agentpack-app` on `PATH`. For an app installed elsewhere, put its absolute path on the `Exec` line and keep the `%u` argument.

```sh
applications_dir="${XDG_DATA_HOME:-$HOME/.local/share}/applications"
install -Dm644 linux/space.microapps.agentpack.desktop "$applications_dir/space.microapps.agentpack.desktop"
xdg-mime default space.microapps.agentpack.desktop x-scheme-handler/agentpack
```

Open an `agentpack://sessions/NODE/SESSION` link to launch a native window at that chat. Sign in to your gateway if prompted. The same link can be passed directly to `agentpack-app`.
