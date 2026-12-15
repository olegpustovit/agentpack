# Project apps

Use Apps on a project page to save and run a development server in the current checkout. The chat header shows Open for the copy running in that chat's checkout. Closing the chat or restarting the gateway leaves the app running. Parking or removing a worktree stops its apps.

## Start, Restart and Stop

Run is one foreground shell command. Set a URL path that answers with a 2xx status. If the app has a separate readiness endpoint, set `ready_path` so the worker checks both paths. Start runs each Prepare command in order before running the app. Restart replaces the process and skips Prepare. Stop ends the app's process group. The Logs panel follows new output while it is open.

Each app copy gets ten consecutive ports beginning at `$PORT`. Configure the foreground server to listen on `$PORT` and derive additional ports with shell arithmetic such as `$((PORT+1))`. Port pins the beginning of the block in the main checkout. Worktrees always use allocated blocks. Configure strict port binding so a collision is visible to the supervisor. For Open from another machine, bind the app to a tailnet-reachable interface and use the direct app address from a device on the tailnet.

A folded pack stores apps and plain environment values with the project. Run `ap pack eject` to move them into `agentpack.toml`. An ejected checkout reads its own manifest. A branch without pack files shows the last captured settings read-only. Run `ap pack fold` to capture repo configuration back into a folded pack.

## Environment and Vault

Add plain variables in the project's Environment section. For a secret, declare its name there, create an env connection in Settings → Vault, and bind that connection to the name. Bind required secrets before starting the app. An optional secret allows the app to run while the variable is unset. Restart to pick up a changed value.

The Vault sends values directly to the local app worker. The worker redacts exact secret values before retaining or streaming logs. Keep application debug output free of encoded or transformed secrets.

Set `git_identity` on the app to the ID of a connected GitHub identity from your account. Find its ID with `list_secrets` or in Vault. Prepare and Run receive `GH_TOKEN`, `GITHUB_TOKEN`, and `NODE_AUTH_TOKEN` from that identity without a separate env connection. Git uses the token for HTTPS on `github.com` and rewrites `git@github.com:`, `ssh://git@github.com/`, and `git://github.com/` URLs to HTTPS. This applies to Git dependencies and submodules. The Git settings live in the app process environment.

For GitHub Packages, configure the npm scope in the project's `.npmrc`, for example `@my-org:registry=https://npm.pkg.github.com` and `//npm.pkg.github.com/:_authToken=${NODE_AUTH_TOKEN}`. The bound identity needs a token the registry accepts with `read:packages`.

Project-level environment is shared across worktrees. To opt in to separate databases or resource names, derive them in Run from `AGENTPACK_WORKTREE`, which is empty in the main checkout. For example, use `DB_NAME=satdb_${AGENTPACK_WORKTREE:-main}`. Agentpack leaves database lifecycle to the project.

## satDB

Choose a Vault GitHub identity with package read access. This example starts satDB's Turbo tasks in streaming mode, assigns the frontend and backend adjacent ports, and shares the Compose project across worktrees. Start Docker first. The initial import can take several minutes.

```toml
[env]
OPENAI_API_KEY = { secret = true, optional = true }
VITE_SATELLITE_CACHE_STALE_MS = "300000"
COMPOSE_PROJECT_NAME = "satdb"

[apps.satdb]
git_identity = "giti-your-identity-id"
prepare = ["bun install --frozen-lockfile"]
run = '''
export SATDB_PORT=$PORT SATDB_BACKEND_PORT=$((PORT+1))
exec bun run turbo run dev --ui=stream --env-mode=loose --filter=@phenixspace-ui/satdb-backend --filter=@phenixspace-ui/satdb-ui --filter=@phenixspace-ui/satdb-importer
'''
port = 8081
url_path = "/satdb/"
ready_path = "/satdb-api/auth/get-session"
```

When signing in over the tailnet, set satDB's auth base URL and trusted origins to the origin you open in the browser.

## Lagrange in phenix-astrosims

Install Bun, uv and Git LFS. Configure access to the project's packages and private assets before preparing it. The Lagrange UI and API use the same port block, so both can run in multiple worktrees.

```toml
[apps.lagrange]
git_identity = "giti-your-identity-id"
prepare = ["uv sync --frozen --extra dev", "bun install --frozen-lockfile"]
run = '''
export LAGRANGE_PORT=$PORT LAGRANGE_API_PORT=$((PORT+1))
exec bun run turbo run dev --ui=stream --env-mode=loose
'''
url_path = "/lagrange/"
```

### On Windows

Run and Prepare run in PowerShell on Windows, not `sh`, so read ports from `$env:PORT` and compute with `[int]`. PowerShell has no `exec`, so the dev server stays a child of the shell. Stop still ends the whole tree. The Windows equivalents of the two run commands are:

```toml
[apps.satdb]
run = '''
$env:SATDB_PORT = $env:PORT; $env:SATDB_BACKEND_PORT = [int]$env:PORT + 1
bun run turbo run dev --ui=stream --env-mode=loose --filter=@phenixspace-ui/satdb-backend --filter=@phenixspace-ui/satdb-ui --filter=@phenixspace-ui/satdb-importer
'''

[apps.lagrange]
run = '''
$env:LAGRANGE_PORT = $env:PORT; $env:LAGRANGE_API_PORT = [int]$env:PORT + 1
bun run turbo run dev --ui=stream --env-mode=loose
'''
```

A definition is shared by every machine, so a project that also runs on Windows needs a command both shells accept, or separate apps per platform.

Both projects' usual development command enables Turbo's terminal UI. Run the underlying Turbo tasks with `--ui=stream` so the worker can retain readable output.

## Use apps from a chat

Call `list_apps` to see the project's definitions, environment names and running copies. `define_app` saves or removes a definition. `set_project_env` declares a secret by name or sets a plain value. `start_app`, `stop_app` and `read_app_logs` use the chat's checkout by default. For browser work, open the URL `start_app` returns and use its reported checkout for edits. Never start an unmanaged dev server from the shell. `start_app` waits for readiness or failure for up to two minutes and returns `starting` if setup is still underway. Call it again to join the same run. A failed result includes the trace ID for `ap logs trace <id>`.
