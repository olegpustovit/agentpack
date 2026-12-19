# Git identities

A git identity is a Vault item that decides who agents commit, push and sign as. It holds an author name and email, an optional ed25519 SSH key, an optional GitHub login used by `gh` and HTTPS pushes, and a label ("Work", "Personal"). Identities replicate to every enrolled machine like agent sign-ins, secrets included, so a new machine needs no git setup.

## Connect GitHub once

In **Vault → Git identities**, add a GitHub identity or sign in on an existing one. Choose the account that has access to the repositories you work on. The login is shared with enrolled machines and applies when a new agent process starts. GitHub CLI (`gh`) needs to be installed on machines where agents use it.

Agentpack recognizes SSH aliases from the launch machine's OpenSSH configuration. For a checkout that must work on machines without that configuration, use **Edit GitHub SSH aliases** on the identity in Vault and enter the alias, such as `github-cx2`. Agents rewrite GitHub SSH remotes to HTTPS in their session environment, including GitHub fetch and push URLs. Your checkout and machine settings stay as they were. For an organization visible to more than one connected account, bind the owner or repository to the identity that has access.

**Disconnect GitHub** removes the saved token from new agent environments as the change replicates. It preserves the identity, repository bindings, and any SSH key. Code-mode commands on the chat’s machine read the current Git identity before each command. Restart existing chats to remove the adapter’s copy of the token, or revoke the GitHub CLI authorization on GitHub to invalidate the token immediately. Sign in again in Vault if GitHub expires or revokes the token. `list_secrets` shows connected GitHub account names and any recorded OAuth scopes.

## Resolution

When a chat starts, the gateway resolves one identity for the session's directory. The first match wins:

1. **Session override**: `git_identity` on the start request (or a restart), stored on the `sessions` row. An empty string means "no identity" (the machine's git settings).
2. **Folder binding**: the longest absolute-path prefix of the session directory, on this node only. Worktrees resolve through `WorktreeOf`, so they inherit their project.
3. **Repository binding**: `host/owner/repo` from `origin` (normalized: `git@github.com:Acme/api.git`, `ssh://git@github.com:22/acme/api`, `https://u@github.com/acme/api.git` → host lowercased, `.git` stripped).
4. **Owner binding**: `host/owner`.
5. **GitHub owner**: a connected login matching the owner, the connected identity with the saved SSH alias, or the only connected identity that can see the owner in its GitHub organizations.
6. **Account default**.
7. Nothing: no variables are injected and the machine's own git config applies.

A binding whose identity is the empty string pins "machine's git settings" at that scope.

## What the agent gets

The identity reaches the agent through the existing `GET /api/sessions/{id}/agent-env` path (`agentSecrets`), only for sessions started by an enabled account that owns the identity, never for shells:

```
GIT_AUTHOR_NAME, GIT_AUTHOR_EMAIL, GIT_COMMITTER_NAME, GIT_COMMITTER_EMAIL
GIT_SSH_COMMAND=ssh -i <key> -o IdentitiesOnly=yes -o IdentityAgent=none     (when the identity has a key)
GH_TOKEN=<token>, GH_HOST=github.com                                                             (when it has a GitHub login)
GIT_CONFIG_COUNT / GIT_CONFIG_KEY_n / GIT_CONFIG_VALUE_n:
  gpg.format=ssh, user.signingkey=<key>.pub, commit.gpgsign=true, tag.gpgsign=true   (key)
  credential.https://github.com.helper=""  then  "!gh auth git-credential"            (GitHub login)
  url.https://github.com/.insteadOf matches GitHub SSH remotes and saved aliases
```

The private key is written by the gateway of the node that starts the session to `$AGENTPACK_HOME/git-identities/<id>/<sha256-of-key>/id_ed25519` (0600, owner-only ACL on Windows) with the `.pub` beside it; ssh needs a path. Env connections shared with agents reserve `GIT_*` names. Agents never receive keys or tokens through MCP.

## State

| Table | Policy | Columns |
|---|---|---|
| `git_identities` | shared row, secret JSON `renewed` by `generation` (like `mcp_credentials`) | `id, account, label, name, email, created_node, created_at, secret` (JSON: `ssh_private, ssh_public, gh_token, gh_login, gh_verified_emails, gh_noreply, gh_scopes, gh_ssh_aliases, key_on_github, generation`) |
| `git_identity_bindings` | shared | `account, scope` (`repo`/`owner`/`folder`), `target`, `node_id` (folder only, else ""), `identity_id` ("" = machine), primary key `(account, scope, target, node_id)` |
| `git_identity_defaults` | shared | `account` (pk), `identity_id` |
| `sessions.git_identity` | column, snapshotted at start | nullable text; NULL = not overridden, "" = machine |

## HTTP API

All `/api/git-identities*` and `/api/git-identity*` routes require an owner browser account or the local CLI (same policy as the Vault's MCP credential routes), honour `?node=` proxying, and record failures through `rustlibs/host/src/obs`. The `/api/github/*` routes use regular session authentication (same as `/api/sessions`), and each account can use only its own identities. JSON field names below are exact; the web UI in `ui/src/features/git-identities/model.ts` reads them.

| Route | Body / query | Response |
|---|---|---|
| `GET /api/git-identities` | | `{default?: id, identities: [Identity], bindings: [{scope, target, node_id?, identity}]}` |
| `POST /api/git-identities` | `{label?, name, email, key: "create"\|"paste"\|"none", private_key?, github_login?: <login step id>, upload?: bool}` | `Identity` |
| `PATCH /api/git-identities/{id}` | `{label?, name?, email?}` | `{}` |
| `DELETE /api/git-identities/{id}?remove_github_key=true` | | `{}`; deletes its bindings; a deleted default falls back to none |
| `PUT /api/git-identities/default` | `{id}` (`""` clears) | `{}` |
| `POST /api/git-identities/{id}/key` | `{upload?: bool}` | `{}`; creates or replaces the key |
| `POST /api/git-identities/{id}/github/keys` | | `{}`; `gh ssh-key add --type authentication` and `--type signing` |
| `PUT /api/git-identities/{id}/github` | `{github_login: <step id>}` | `{}`; attaches a finished login |
| `DELETE /api/git-identities/{id}/github` | | `{}`; removes the token from Vault |
| `PUT /api/git-identities/{id}/github/aliases` | `{aliases: [host]}` | `{}`; replaces shared GitHub SSH aliases |
| `POST /api/git-identities/github/login` | `{method: "browser"}` | login step, same shape as agent logins: `{id, state: "waiting"\|"done"\|"failed", url?, code?, error?, expires_at?}` |
| `GET /api/git-identities/github/login/{step}` | | login step |
| `DELETE /api/git-identities/github/login/{step}` | | `{}` |
| `GET /api/git-identities/github/login/{step}/profile` | | `{login, name, emails: [verified], noreply, private: bool}` |
| `GET /api/git-identities/scan` (per node via `?node=`) | | `{name, email, github?: login, keys: [{path, fingerprint, state: "importable"\|"passphrase"\|"unreadable", on_github?: bool}]}`. Never private key bytes. |
| `POST /api/git-identities/import` | `{default?: email, items: [{name, email, github?, key: {node, path} \| null}]}` | `{}`; fetches each chosen key from its node over the mesh (mesh-only route `GET /api/git-identities/scan/key?path=`), creates identities |
| `GET /api/git-identity?path=DIR` (per node) | | `Resolved`: `{identity?, via: "session"\|"folder"\|"repo"\|"owner"\|"default"\|"machine", target?, remote?, repo_email?, can_push?}` |
| `PUT /api/git-identity-bindings` (per node) | `{path, scope, identity, replace?: bool}` | `{}`; the node turns `path` into the target (folder path, or `origin`'s repo/owner). `replace` removes the binding that currently applies at a narrower or the owner scope first |
| `DELETE /api/git-identity-bindings` (per node) | `{path}` | `{}`; removes the folder and repository bindings for `path` |
| `PUT /api/git-identity-bindings/target` (per node) | `{scope, target, identity}` | `{}`; sets a single binding using its folder path, `host/owner/repo`, or `host/owner` |
| `DELETE /api/git-identity-bindings/target` (per node) | `{scope, target}` | `{}`; removes that binding |
| `GET /api/sessions/{id}/git-identity` | | `Resolved` for that session (`via: "session"` when overridden) |
| `POST /api/sessions/{id}/restart` | adds optional `{git_identity}` | restarts with the new override |
| `POST /api/sessions` | adds optional `git_identity` and `github: {account, owner, name, branch?}` | resolves or clones the repository on the target node before starting |
| `GET /api/github/accounts` | | `{accounts: [{id, login, name, owners: [string]}]}` — the caller's identities that carry a GitHub token; `owners` is the login plus visible organizations (cached 10 minutes) |
| `GET /api/github/repos?account=ID&q=TEXT&cursor=C` | | `{repos: [{owner, name, private, default_branch, clone_url, pushed_at}], next}` — newest push first, filtered by `q`, paged, cached 1 minute per account and query |
| `GET /api/github/branches?account=ID&owner=O&name=N` | | `{branches: [string], default_branch}` |
| `GET /api/github/checkout?owner=O&name=N` (per node via `?node=`) | | `{path, reuse}` — reuses an existing checkout with the same normalized `origin`, or returns `<workspace>/projects/<slug>` (`-2..` on collision) |

`Identity` = `{id, label, name, email, uses, github?: {login, verified_emails, noreply, connected, scopes?}, github_ssh_aliases?, key?: {fingerprint, public_key, on_github}}`. `uses` counts bindings.

GitHub login runs `gh auth login --hostname github.com --web --git-protocol ssh --skip-ssh-key --scopes admin:public_key,admin:ssh_signing_key,user:email[,SCOPE...]` in a hidden terminal with a throwaway `GH_CONFIG_DIR` on the gateway's machine, exactly like agent logins (`rustlibs/host/src/gateway/credentials/agent_login.rs`), then keeps only `gh auth token` and the profile (`gh api user`, `gh api user/emails`). `POST /api/git-identities/github/login` takes `{method: "browser", scopes?: [string]}`; each extra scope must match `^[a-z][a-z_:]{0,62}$`, and gh always adds `repo`, `read:org` and `gist`. The identity records the scopes from the `X-OAuth-Scopes` header. Signing in again (`PUT /api/git-identities/{id}/github`) replaces the token and scopes in place, so the ID, key and bindings stay, and the change replicates to every machine. Vault's sign-in sheet preselects `read:packages` for a new identity and the current extra scopes for a repeat sign-in. Never log the token, the device code, or key material.

`can_push` comes from `gh api repos/{owner}/{repo} --jq .permissions.push` with the identity's token, cached for ten minutes; absent when unknown.

## CLI and MCP

The CLI uses the local gateway. It uses the bound account or selects the first enabled owner if no account is bound. Use `ap gateway whoami EMAIL` to select an owner account.

- `ap git identity list` shows identity IDs, labels, authors, the account default, SSH key fingerprints and GitHub logins.
- `ap git identity add LABEL --name NAME --email EMAIL` generates an SSH key and prints its public key. Use `--key FILE` to read an existing private key or `--no-key` to create the identity without a key.
- `ap git identity default ID` sets the account default. Pass `""` to clear it.
- `ap git identity delete ID` asks you to type the label. Use `--yes` for non-interactive deletion.
- `ap git bind TARGET ID` and `ap git unbind TARGET` set and remove one binding. Quote `host/owner/*` to bind an owner. Use `host/owner/repo` for a repository, or use a folder path. Prefix an ambiguous relative folder, such as `team/project/src`, with `./`. Pass `""` as the identity ID to bind the machine's Git settings.
- `ap git which [DIR]` prints `Label <email> via <reason>` for the supplied directory or the current directory. With machine settings it prints the reason.
- MCP `start_session` accepts `git_identity`. Omit it to use resolution or pass an empty string to use the machine's Git settings. `list_chat_options` lists the calling account's identities as `{id, label, email}`.

## Older peers

Every UI read treats a 404 as `Needs update`. A peer without these routes simply resolves nothing (machine settings).
