# Gateway user services

Run `ap` in an interactive terminal to start the gateway and open the Agentpack app if installed.
Use the gateway commands to install and manage a user service from a terminal or script.

```text
ap gateway install
ap gateway status
ap gateway stop
ap gateway uninstall
```

`ap gateway install` installs or refreshes the login service for the current OS
user and waits for it to start. The service uses the current executable and
`AGENTPACK_HOME`. If a service manager is unavailable, `ap gateway start` can
still start the gateway as a detached process for the current boot.

- Linux uses `systemctl --user` and writes the unit under
  `$XDG_CONFIG_HOME/systemd/user` (default `~/.config/systemd/user`).
  Agentpack tries to enable lingering so the gateway starts at boot and
  survives logout. If it fails, it prints the `loginctl enable-linger` command.
- macOS uses a LaunchAgent at
  `~/Library/LaunchAgents/space.microapps.agentpack.gateway.plist`.
- Windows uses an interactive Scheduled Task named `Agentpack Gateway-<your SID>`.
  The task checks at login and every minute while you are logged in.

`ap gateway stop` disables login startup. `ap gateway uninstall` also removes the
service definition. Gateway data and session workers remain in place. Use
`ap gateway stop-agents` before stopping the gateway if you also want to end the
sessions. Linux service logs are in the user journal. macOS CLI and Windows service logs are in
`$AGENTPACK_HOME/network/gateway-service.log`.

## macOS desktop background gateway

The app uses a bundled LaunchAgent under your macOS login. Closing the window
or quitting the app leaves the gateway available. If macOS asks for approval,
allow Agentpack in Login Items, then return to the app. Before moving it to the
Trash, use **Gateway → Remove Gateway Login Service**. The app can
also open an existing CLI-managed gateway. To hand login startup over to the
app, run `ap gateway uninstall` first, then open Agentpack and enable the
background gateway. Data remains in the same default state directory.

## Update the mesh

The machine list can show **Needs update** while a machine is reachable.
Machines shows the last known version and indicates where the state schema
differs from the local gateway. Use **Update** on a machine or **Update all**
in Machines to bring older machines up to the newest version in the mesh.
CLI gateways select the newer of that mesh version and the latest stable
GitHub release. They refuse updates to an equal or older version. For a gateway
bundled with the macOS app, use **Agentpack → Check for Updates** to update the
app and its gateway together.

Use `make ship-patch` for a stable patch or `make ship-dev` to publish a
development build with pinned installers and checksums. A development build
can participate in mesh updates as soon as its release assets are published.
For a machine whose gateway predates remote updates, run the release's pinned
installer on that machine once, then run `ap gateway start`.

## Personal Tailscale sharing

Sharing is on by default, like Agentnet discovery: every machine with Tailscale running
appears in the gateway's machine selector without any setup. Turn it off or check it with:

```text
agentpack gateway sharing off
agentpack gateway sharing status
```

The gateway listens only on its Tailscale address, port 7421. It discovers online peers
using the local Tailscale daemon and accepts your own untagged Tailscale identity by
default. Incoming connections are authenticated using Tailscale WhoIs against their
actual source address. Tailscale ACLs still apply.

Other accounts and tagged servers need explicit permission on each receiving machine:

```text
agentpack gateway sharing allow nYourStableNodeID
agentpack gateway sharing allow tag:my-server
agentpack gateway sharing revoke tag:my-server
agentpack gateway sharing off
```

Use stable node IDs from `tailscale status --json`; hostnames and arbitrary IP addresses
are not accepted as remote targets. A tagged public gateway must explicitly allow its
personal machines, and those machines must allow that gateway's node ID or tag.

Sharing off closes tailnet access and app connections within five seconds while
local CLI sessions continue. The public gateway's machine selector shows actual allowed,
reachable Agentpack nodes. Folder paths and package installs apply to the selected
machine. The public client never receives private node credentials.
