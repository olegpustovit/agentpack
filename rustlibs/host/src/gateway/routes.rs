use super::*;
use std::collections::HashMap;
use std::time::Duration;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Policy {
    Account,
    Public,
    Owner,
    Cli,
    Machine,
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum PeerAccess {
    None,
    Read,
    Write,
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Timeout {
    Default,
    Slow,
    Probe,
    Trace,
    Minute,
    Long,
}

impl Timeout {
    pub(super) fn client(self) -> Duration {
        Duration::from_secs(match self {
            Self::Long => 120,
            Self::Minute => 60,
            Self::Trace => 5,
            _ => 2,
        })
    }
}

pub(super) enum Handler {
    ReadState(fn(&mut Handle, &std::path::Path, &Call) -> Result<Reply, Failure>),
    Serve(fn(&mut Gateway, &mut Request, &Call) -> Result<Reply, Failure>),
    // Streams and worker dispatches take ownership of the socket after authorization.
    Stream(fn(&mut Gateway, Request, &Call)),
}

pub(super) struct Route {
    pub pattern: &'static str,
    pub handler: Handler,
    pub policy: Policy,
    pub peer: PeerAccess,
    pub timeout: Timeout,
    pub session: bool,
    pub mesh_only: bool,
    pub no_etag: bool,
    pub stream_socket: bool,
    pub worker: &'static str,
}

impl Route {
    fn split(&self) -> (&str, &str) {
        self.pattern.split_once(' ').unwrap_or(("", self.pattern))
    }

    pub(super) fn accepts_peer(&self, method: &Method) -> bool {
        self.peer != PeerAccess::None && self.split().0 == method.as_str()
    }

    pub(super) fn etag(&self) -> bool {
        !self.no_etag && self.split().1.starts_with("/api/")
    }
}

macro_rules! route {
    ($pattern:literal, $handler:expr $(, $key:ident: $value:expr)*) => {
        Route { $($key: $value,)* ..Route {
            pattern: $pattern, handler: $handler, policy: Policy::Account,
            peer: PeerAccess::None, timeout: Timeout::Default, session: false,
            mesh_only: false, no_etag: false, stream_socket: false, worker: "",
        }}
    };
}

use Handler::{ReadState, Serve, Stream};
use PeerAccess::{Read, Write};
use Policy::{Owner, Public};
use Timeout::Long;

#[rustfmt::skip]
static ROUTES: &[Route] = &[
    route!("/", Serve(web_unavailable), policy: Public),
    route!("GET /healthz", Serve(health), policy: Public),
    route!("/mcp", Stream(mcp::serve), policy: Public),
    route!("GET /.well-known/oauth-authorization-server", Serve(mcp::oauth::metadata), policy: Public),
    route!("GET /.well-known/oauth-authorization-server/mcp", Serve(mcp::oauth::metadata), policy: Public),
    route!("GET /.well-known/oauth-protected-resource", Serve(mcp::oauth::metadata), policy: Public),
    route!("GET /.well-known/oauth-protected-resource/mcp", Serve(mcp::oauth::metadata), policy: Public),
    route!("GET /login", Serve(mcp::oauth::login), policy: Public),
    route!("POST /login", Serve(mcp::oauth::login), policy: Public),
    route!("GET /oauth/authorize", Serve(mcp::oauth::authorize), policy: Public),
    route!("POST /oauth/authorize", Serve(mcp::oauth::authorize), policy: Public),
    route!("POST /oauth/register", Serve(mcp::oauth::register), policy: Public),
    route!("POST /oauth/token", Serve(mcp::oauth::token), policy: Public),
    route!("POST /oauth/revoke", Serve(mcp::oauth::revoke), policy: Public),
    route!("/oauth/", Serve(mcp::oauth::fallback), policy: Public),
    route!("/api/", Serve(not_found)),
    route!("GET /api/config", Serve(config), policy: Public, no_etag: true),
    route!("POST /api/exec", Stream(mcp::code::remote::serve), policy: Owner, peer: Write, timeout: Long),
    route!("POST /api/sessions/{id}/move", Stream(replication::moves::start), peer: Write, session: true, timeout: Long),
    route!("POST /api/mesh/moves", Serve(replication::moves::receive), peer: Write, timeout: Long),
    route!("GET /api/mesh/moves/{id}/bundle", Stream(replication::moves::bundle), peer: Read, timeout: Long, no_etag: true),
    route!("POST /api/mesh/moves/{id}/ready", Serve(replication::moves::finish), peer: Write, timeout: Long),
    route!("POST /api/mesh/moves/{id}/failed", Serve(replication::moves::finish), peer: Write),
    route!("GET /api/cache/{cache_key}", Serve(replication::cache::serve), peer: Read, timeout: Long),
    route!("GET /api/sync/log", Stream(replication::sync_log), peer: Read, mesh_only: true),
    route!("GET /api/sync/events", Stream(replication::events), peer: Read, no_etag: true, stream_socket: true),
    route!("POST /api/sync/main/release", Serve(replication::sync), policy: Policy::Machine, peer: Read),
    route!("GET /api/library/replication/peers", Serve(replication::peers), timeout: Timeout::Slow),
    route!("GET /api/library/replication/removed-peers", Serve(replication::removed_peers), policy: Owner),
    route!("POST /api/library/replication/peers", Serve(replication::peers), policy: Owner, timeout: Timeout::Slow),
    route!("DELETE /api/library/replication/peers/{peer}", Serve(replication::peers), policy: Owner, timeout: Timeout::Slow),
    route!("POST /api/library/replication/sync", Serve(replication::peers), policy: Owner, timeout: Timeout::Slow),
    route!("GET /api/machine", Serve(mesh::machine), peer: Read),
    route!("GET /api/nodes", Stream(mesh::nodes)),
    route!("GET /api/topology", Stream(mesh::topology)),
    route!("GET /api/settings", Serve(mesh::settings)),
    route!("DELETE /api/projects/checkouts", Serve(projects::remove_checkouts), policy: Owner, peer: Write, timeout: Long),
    route!("GET /api/projects", Stream(projects::projects), peer: Read, timeout: Timeout::Probe),
    route!("POST /api/projects/pack", Serve(projects::move_pack), policy: Owner, peer: Write, timeout: Long),
    route!("GET /api/projects/files", Stream(projects::tracked_files), peer: Read),
    route!("GET /api/projects/artifacts", Serve(projects::artifacts::list), peer: Write, timeout: Timeout::Slow),
    route!("POST /api/projects/artifacts/extract", Serve(projects::artifacts::moves::extract), peer: Write, timeout: Long),
    route!("GET /api/projects/artifacts/put-back", Serve(projects::artifacts::moves::put_back_outcome), peer: Write, no_etag: true),
    route!("POST /api/projects/artifacts/put-back", Serve(projects::artifacts::moves::put_back), peer: Write, timeout: Long),
    route!("POST /api/library/packages", Serve(projects::save_package), peer: Write, timeout: Timeout::Minute),
    route!("GET /api/projects/mcp-command", Serve(projects::mcp_command), policy: Owner, peer: Write, no_etag: true),
    route!("POST /api/packages/latest", Stream(projects::package_latest), peer: Read, timeout: Timeout::Slow),
    route!("GET /api/packages", Serve(projects::packages), peer: Read),
    route!("POST /api/packages", Stream(projects::package_edit::install), peer: Write),
    route!("PATCH /api/packages", Stream(projects::package_edit::update), peer: Write, timeout: Long),
    route!("DELETE /api/packages", Stream(projects::package_edit::remove), peer: Write, timeout: Long),
    route!("POST /api/packages/undo", Stream(projects::package_edit::undo), peer: Write, timeout: Long),
    route!("GET /api/packages/global", Serve(projects::global::list), peer: Read, timeout: Timeout::Minute),
    route!("POST /api/packages/global", Stream(projects::global::create), peer: Write, timeout: Long),
    route!("PUT /api/packages/global/{id}/scopes", Serve(projects::global::scopes), peer: Write, timeout: Timeout::Minute),
    route!("PATCH /api/packages/global/{id}", Stream(projects::global::update), peer: Write, timeout: Long),
    route!("DELETE /api/packages/global/{id}", Serve(projects::global::remove), peer: Write, timeout: Timeout::Minute),
    route!("PUT /api/projects/settings", Stream(projects::package_edit::settings), policy: Owner, peer: Write, timeout: Long),
    route!("GET /api/projects/apps", Serve(projects::apps), peer: Read),
    route!("PUT /api/projects/apps/{name}", Serve(projects::apps), peer: Write),
    route!("PUT /api/projects/app-env/{name}", Serve(projects::apps), peer: Write),
    route!("PUT /api/projects/app-env/{name}/binding", Serve(projects::apps), peer: Write),
    route!("GET /api/local/app-runs/{run}/env", Serve(projects::environment), policy: Policy::Cli, no_etag: true),
    route!("GET /api/projects/apps/{name}/instance", Serve(projects::apps), peer: Read, no_etag: true),
    route!("GET /api/projects/apps/{name}/logs", Stream(projects::logs), peer: Read, no_etag: true, stream_socket: true),
    route!("POST /api/projects/apps/{name}/start", Serve(projects::apps), peer: Write, timeout: Long),
    route!("POST /api/projects/apps/{name}/stop", Serve(projects::apps), peer: Write, timeout: Long),
    route!("DELETE /api/library/agentpacks/{id}", Serve(projects::delete_library_item), peer: Write, timeout: Timeout::Slow),
    route!("DELETE /api/library/packages/{id}", Serve(projects::delete_library_item), peer: Write, timeout: Timeout::Slow),
    route!("GET /api/library/agentpacks", Stream(projects::agentpacks), peer: Read, timeout: Timeout::Slow),
    route!("GET /api/library/agentpacks/{id}", Stream(projects::agentpack), peer: Read, timeout: Timeout::Slow),
    route!("GET /api/library/agentpacks/{id}/conflict", Serve(projects::conflict), peer: Read, timeout: Timeout::Slow),
    route!("POST /api/library/agentpacks/{id}/resolve", Serve(projects::resolve_conflict), peer: Write, timeout: Timeout::Slow),
    route!("POST /api/library/agentpacks", Serve(projects::save_agentpack), peer: Write, timeout: Timeout::Slow),
    route!("PATCH /api/library/agentpacks/{id}", Serve(projects::rename_agentpack), peer: Write, timeout: Timeout::Slow),
    route!("GET /api/library/agentpacks/{id}/revisions/{revision}/restore-preview", Serve(projects::restore_preview), peer: Read, timeout: Timeout::Slow),
    route!("POST /api/library/agentpacks/{id}/revisions/{revision}/restore", Serve(projects::restore), peer: Write, timeout: Timeout::Slow),
    route!("GET /api/library/packages", Stream(projects::library_packages), peer: Read, timeout: Timeout::Slow),
    route!("GET /api/library/catalog", Stream(projects::catalog), timeout: Timeout::Slow),
    route!("POST /api/library/latest", Stream(projects::latest), peer: Read, timeout: Timeout::Slow),
    route!("GET /api/library/drafts", Serve(projects::drafts), timeout: Timeout::Slow),
    route!("POST /api/library/drafts", Serve(projects::drafts), timeout: Timeout::Slow),
    route!("POST /api/library/draft-state", Stream(projects::draft_state), peer: Read, timeout: Timeout::Slow),
    route!("POST /api/library/drafts/{id}/review", Stream(projects::review_draft), timeout: Timeout::Slow),
    route!("DELETE /api/library/drafts/{id}", Serve(projects::drafts), timeout: Timeout::Slow),
    route!("GET /api/omp/settings", Serve(projects::settings), peer: Read),
    route!("PUT /api/omp/settings/{key}", Serve(projects::settings), policy: Owner),
    route!("DELETE /api/omp/settings/{key}", Serve(projects::settings), policy: Owner),
    route!("GET /api/omp/models", Serve(projects::models), peer: Read),
    route!("POST /api/settings/public", Stream(mesh::set_public)),
    route!("POST /api/settings/sharing", Serve(mesh::sharing), policy: Owner),
    route!("GET /api/status", Serve(status), policy: Public, no_etag: true),
    route!("POST /api/claim", Serve(claim), policy: Public),
    route!("POST /api/login", Serve(login), policy: Public),
    route!("POST /api/logout", Serve(logout)),
    route!("POST /api/logout/push", Serve(logout)),
    route!("GET /api/logout-all", Serve(mutation_receipts::logout_outcome), policy: Public, no_etag: true),
    route!("POST /api/logout-all", Serve(logout)),
    route!("POST /api/logout-all/push", Serve(logout)),
    route!("GET /api/mutation-outcome", Serve(mutation_receipts::outcome), peer: Write, no_etag: true),
    route!("POST /api/telemetry", Serve(diagnostics::telemetry)),
    route!("GET /api/version/latest", Stream(update::version)),
    route!("GET /api/node/update", Serve(update::status), peer: Read),
    route!("POST /api/node/update", Stream(update::start), policy: Owner, peer: Write),
    route!("POST /api/push/subscription", Serve(push::subscribe)),
    route!("PATCH /api/push/subscription", Serve(push::preferences)),
    route!("DELETE /api/push/subscription", Serve(push::subscribe)),
    route!("POST /api/push/test", Stream(push::test)),
    route!("GET /api/usage", Serve(usage::report)),
    route!("GET /api/limits", Serve(usage::limits), peer: Read, timeout: Timeout::Slow),
    route!("POST /api/limits/refresh", Stream(usage::refresh), peer: Write),
    route!("GET /api/ui-usage", Serve(diagnostics::usage), peer: Read),
    route!("GET /api/debug/timings", Serve(diagnostics::timings)),
    route!("POST /api/debug/timings", Serve(diagnostics::timings)),
    route!("GET /api/debug/pprof/{name...}", Serve(diagnostics::profile), policy: Policy::Cli),
    route!("POST /api/logs/ingest", Serve(diagnostics::peer), peer: Read),
    route!("GET /api/logs/trace/{trace}", Serve(diagnostics::peer), peer: Read),
    route!("GET /api/logs/issues", Stream(diagnostics::read_issues)),
    route!("GET /api/logs/issues/{fingerprint}", Stream(diagnostics::read_issues)),
    route!("GET /api/logs/traces/{trace}", Serve(diagnostics::traces), timeout: Timeout::Trace),
    route!("POST /api/logs/issues/{fingerprint}/resolve", Serve(diagnostics::issues)),
    route!("POST /api/logs/issues/{fingerprint}/reopen", Serve(diagnostics::issues)),
    route!("POST /api/logs/issues/{fingerprint}/ignore", Serve(diagnostics::issues)),
    route!("POST /api/local/sessions/{id}/presence", Serve(presence::set), policy: Policy::Cli),
    route!("DELETE /api/local/sessions/{id}/presence", Serve(presence::set), policy: Policy::Cli),
    route!("GET /api/events", Stream(events::serve), peer: Read, no_etag: true, stream_socket: true),
    route!("GET /api/identity", Stream(lifecycle::identity), peer: Read),
    route!("POST /api/node/stop", Serve(lifecycle::stop_node), policy: Owner, timeout: Long),
    route!("POST /api/node/stop-agents", Stream(sessions::stop_agents)),
    route!("GET /mcp-oauth/callback", Stream(credentials::mcp::serve_mcp_oauth_callback), policy: Public),
    route!("GET /api/agents", Stream(credentials::agent_login::serve_agents), peer: Read, timeout: Timeout::Probe),
    route!("GET /api/agents/shared", Serve(credentials::agent_login::serve_agents_shared), policy: Owner),
    route!("POST /api/agents/{harness}/login", Serve(credentials::agent_login::serve_agent_login_start), policy: Owner, peer: Write),
    route!("GET /api/agents/{harness}/login/{id}", Serve(credentials::agent_login::serve_agent_login_status), policy: Owner, peer: Read),
    route!("POST /api/agents/{harness}/login/{id}", Serve(credentials::agent_login::serve_agent_login_input), policy: Owner, peer: Write),
    route!("DELETE /api/agents/{harness}/login/{id}", Serve(credentials::agent_login::serve_agent_login_cancel), policy: Owner, peer: Write),
    route!("POST /api/agents/{harness}/logout", Serve(credentials::agent_login::serve_agent_logout), policy: Owner, peer: Write),
    route!("GET /api/agents/defaults", Serve(agent_defaults), peer: Read),
    route!("PUT /api/agents/defaults", Serve(agent_defaults), policy: Owner),
    route!("GET /api/git-identities", Serve(credentials::git_identities::serve_list_git_identities), policy: Owner, peer: Read),
    route!("POST /api/git-identities", Serve(credentials::git_identities::serve_create_git_identity), policy: Owner, peer: Write, timeout: Timeout::Minute),
    route!("PATCH /api/git-identities/{id}", Serve(credentials::git_identities::serve_update_git_identity), policy: Owner, peer: Write),
    route!("DELETE /api/git-identities/{id}", Serve(credentials::git_identities::serve_delete_git_identity), policy: Owner, peer: Write, timeout: Timeout::Minute),
    route!("PUT /api/git-identities/default", Serve(credentials::git_identities::serve_set_git_identity_default), policy: Owner, peer: Write),
    route!("POST /api/git-identities/{id}/key", Serve(credentials::git_identities::serve_replace_git_identity_key), policy: Owner, peer: Write, timeout: Timeout::Minute),
    route!("POST /api/git-identities/github/login", Serve(credentials::git_identities::serve_start_github_login), policy: Owner, peer: Write, timeout: Timeout::Minute),
    route!("GET /api/git-identities/github/login/{step}", Serve(credentials::git_identities::serve_get_github_login), policy: Owner, peer: Read, no_etag: true),
    route!("DELETE /api/git-identities/github/login/{step}", Serve(credentials::git_identities::serve_delete_github_login), policy: Owner, peer: Write),
    route!("GET /api/git-identities/github/login/{step}/profile", Serve(credentials::git_identities::serve_get_github_profile), policy: Owner, peer: Read, no_etag: true),
    route!("PUT /api/git-identities/{id}/github", Serve(credentials::git_identities::serve_attach_github_login), policy: Owner, peer: Write),
    route!("DELETE /api/git-identities/{id}/github", Serve(credentials::git_identities::serve_disconnect_github_identity), policy: Owner, peer: Write),
    route!("PUT /api/git-identities/{id}/github/aliases", Serve(credentials::git_identities::serve_set_github_ssh_aliases), policy: Owner, peer: Write),
    route!("POST /api/git-identities/{id}/github/keys", Serve(credentials::git_identities::serve_upload_git_identity_keys), policy: Owner, peer: Write, timeout: Timeout::Minute),
    route!("GET /api/git-identities/scan", Serve(credentials::git_identities::serve_scan_git_identities), policy: Owner, peer: Read, timeout: Timeout::Slow),
    route!("GET /api/git-identities/scan/key", Serve(credentials::git_identities::serve_git_identity_scan_key), policy: Owner, peer: Write, mesh_only: true, no_etag: true),
    route!("POST /api/git-identities/import", Serve(credentials::git_identities::serve_import_git_identities), policy: Owner, peer: Write, timeout: Timeout::Minute),
    route!("GET /api/git-identity", Stream(credentials::git_identities::serve_git_identity_resolve), policy: Owner, peer: Read),
    route!("PUT /api/git-identity-bindings", Serve(credentials::git_identities::serve_set_git_identity_binding), policy: Owner, peer: Write),
    route!("DELETE /api/git-identity-bindings", Serve(credentials::git_identities::serve_delete_git_identity_bindings), policy: Owner, peer: Write),
    route!("PUT /api/git-identity-bindings/target", Serve(credentials::git_identities::serve_change_git_identity_target_binding), policy: Owner, peer: Write),
    route!("DELETE /api/git-identity-bindings/target", Serve(credentials::git_identities::serve_change_git_identity_target_binding), policy: Owner, peer: Write),
    route!("POST /api/mcp/servers", Serve(credentials::mcp::serve_add_mcp_server), policy: Owner, peer: Write, timeout: Timeout::Minute),
    route!("GET /api/mcp/credentials", Serve(credentials::mcp::serve_list_mcp_credentials), timeout: Timeout::Minute),
    route!("POST /api/mcp/credentials", Serve(credentials::mcp::serve_create_mcp_credential), timeout: Timeout::Minute),
    route!("POST /api/mcp/credentials/revoke-all", Serve(credentials::mcp::serve_revoke_all_mcp_credentials), timeout: Timeout::Minute),
    route!("PATCH /api/mcp/credentials/{id}", Serve(credentials::mcp::serve_replace_mcp_values), timeout: Timeout::Minute),
    route!("DELETE /api/mcp/credentials/{id}", Serve(credentials::mcp::serve_delete_mcp_credential), timeout: Timeout::Minute),
    route!("POST /api/mcp/credentials/{id}/approvals", Serve(credentials::mcp::serve_mcp_approval), timeout: Timeout::Minute),
    route!("DELETE /api/mcp/credentials/{id}/approvals", Serve(credentials::mcp::serve_mcp_approval), timeout: Timeout::Minute),
    route!("GET /api/mcp/credentials/{id}/secret", Serve(credentials::mcp::serve_mcp_credential_secret), timeout: Timeout::Minute),
    route!("POST /api/mcp/credentials/{id}/refresh", Serve(credentials::mcp::serve_refresh_mcp_credential), peer: Read, timeout: Timeout::Minute),
    route!("PUT /api/projects/mcp-login", Serve(credentials::mcp::serve_project_mcp_login), peer: Write, timeout: Timeout::Minute),
    route!("POST /api/mcp/logins", Stream(credentials::mcp::serve_start_mcp_login), timeout: Timeout::Minute),
    route!("GET /api/mcp/logins/{login}", Serve(credentials::mcp::serve_get_mcp_login), timeout: Timeout::Minute),
    route!("POST /api/mcp/credentials/{id}/finish-rotation", Serve(credentials::vault_fence::serve_finish_committed_mcp_rotation), timeout: Timeout::Minute),
    route!("POST /api/mcp/logins/{login}/finish", Serve(credentials::vault_fence::serve_finish_committed_mcp_login), timeout: Timeout::Minute),
    route!("POST /api/mcp/credentials/{id}/seal", Serve(credentials::vault_fence::serve_convert_legacy_mcp), timeout: Timeout::Minute),
    route!("GET /api/library/replication/vault-readiness", Serve(credentials::vault_fence::serve_vault_readiness), policy: Owner, timeout: Timeout::Slow),
    route!("POST /api/sync/vault/mcp-proof", Serve(credentials::vault_fence::serve_mcp_conversion_proof), peer: Read, mesh_only: true),
    route!("GET /api/sessions/{id}/agent-env", Stream(credentials::mcp::serve_session_agent_env), policy: Policy::Cli, no_etag: true),
    route!("GET /api/sessions/{id}/git-identity", Stream(credentials::git_identities::serve_session_git_identity), policy: Owner, peer: Read, session: true),
    route!("GET /api/crew/agents", ReadState(crew_threads::read_agents)),
    route!("POST /api/crew/agents", Serve(crew_threads::agents), peer: Write),
    route!("PATCH /api/crew/agents/{id}", Serve(crew_threads::agent_detail), peer: Write),
    route!("DELETE /api/crew/agents/{id}", Serve(crew_threads::agent_detail), peer: Write),
    route!("GET /api/crew/memories", ReadState(crew_threads::memory::list)),
    route!("POST /api/crew/memories", Serve(crew_threads::memory::serve), peer: Write),
    route!("PATCH /api/crew/memories/{id}", Serve(crew_threads::memory::serve), peer: Write),
    route!("GET /api/crew/wakes", ReadState(crew_threads::read_wakes)),
    route!("POST /api/crew/wakes", Serve(crew_threads::wakes), peer: Write),
    route!("PATCH /api/crew/wakes/{id}", Serve(crew_threads::wake_detail), peer: Write),
    route!("DELETE /api/crew/wakes/{id}", Serve(crew_threads::wake_detail), peer: Write),
    route!("POST /api/crew/wakes/{id}/run", Serve(crew_threads::wake_run), peer: Write),
    route!("GET /api/crew/wakes/{id}/runs", ReadState(crew_threads::wake_runs)),
    route!("POST /api/crew/threads/{id}/blobs", Serve(crew_threads::blob), peer: Write, timeout: Long),
    route!("GET /api/crew/threads/{id}/blobs/{sha}", ReadState(crew_threads::read_blob), peer: Read),
    route!("GET /api/crew/threads", ReadState(crew_threads::read_threads)),
    route!("POST /api/crew/threads", Serve(crew_threads::list), peer: Write),
    route!("GET /api/crew/threads/{id}", ReadState(crew_threads::read_thread)),
    route!("PUT /api/crew/threads/{id}", Serve(crew_threads::thread_detail), peer: Write),
    route!("PATCH /api/crew/threads/{id}", Serve(crew_threads::thread_detail), peer: Write),
    route!("DELETE /api/crew/threads/{id}", Serve(crew_threads::thread_detail), peer: Write),
    route!("GET /api/crew/threads/{id}/items", ReadState(crew_threads::thread_items)),
    route!("GET /api/crew/threads/{id}/progress", Stream(crew_threads::progress), peer: Write, no_etag: true),
    route!("POST /api/crew/threads/{id}/items", Stream(crew_threads::post_item), peer: Write),
    route!("POST /api/crew/threads/{id}/stop", Serve(crew_threads::stop), peer: Write),
    route!("POST /api/crew/threads/{id}/continue", Serve(crew_threads::resume), peer: Write),
    route!("POST /api/crew/threads/{id}/items/{seq}/answer", Stream(crew_threads::answer), peer: Write),
    route!("GET /api/crew/threads/{id}/turns/{turn}/receipt", ReadState(crew_threads::turn_receipt)),
    route!("POST /api/mesh/crew-builds", Stream(crew_threads::start_build), peer: Write, mesh_only: true, timeout: Long),
    route!("GET /api/sessions", Stream(saved_sessions::list), peer: Read),
    route!("GET /api/sessions/{id}", Stream(saved_sessions::list), peer: Read),
    route!("POST /api/sessions", Stream(sessions::start::start), peer: Write, timeout: Long),
    route!("POST /api/sessions/{id}/resume", Stream(sessions::resume::resume), peer: Write, session: true),
    route!("POST /api/sessions/{id}/harness", Stream(sessions::resume::harness), peer: Write, session: true),
    route!("POST /api/sessions/{id}/tools", Serve(sessions::resume::tools), peer: Write, session: true),
    route!("POST /api/sessions/{id}/fork", Stream(sessions::resume::fork), peer: Write, session: true),
    route!("PATCH /api/sessions/{id}", Serve(sessions::update), peer: Write, session: true),
    route!("POST /api/sessions/{id}/stop", Stream(sessions::stop), peer: Write, session: true, timeout: Long),
    route!("GET /api/recent", Serve(sessions::recent::read), peer: Read),
    route!("DELETE /api/recent", Serve(sessions::recent::forget), peer: Write),
    route!("POST /api/folders", Serve(sessions::folders::create), peer: Write),
    route!("GET /api/folders", Stream(sessions::folders::list), peer: Read),
    route!("GET /api/folders/found", Stream(sessions::folders::found), peer: Read, timeout: Timeout::Probe),
    route!("GET /api/github/accounts", Stream(sessions::github::serve), timeout: Timeout::Minute),
    route!("GET /api/github/repos", Stream(sessions::github::serve), timeout: Timeout::Minute),
    route!("GET /api/github/branches", Stream(sessions::github::serve), timeout: Timeout::Minute),
    route!("GET /api/github/checkout", Stream(sessions::folders::github_checkout), peer: Read),
    route!("GET /api/agent-snapshot", ReadState(sessions::agents::snapshot)),
    route!("GET /api/worktrees/settings", Serve(worktrees::settings), peer: Read),
    route!("GET /api/worktrees", Stream(worktrees::list), peer: Read),
    route!("POST /api/worktrees/clean", Stream(worktrees::clean::serve), policy: Owner, peer: Write, timeout: Long),
    route!("GET /api/worktrees/remove", Serve(worktrees::remove_outcome), policy: Owner, peer: Write, no_etag: true),
    route!("POST /api/worktrees/remove", Stream(worktrees::remove), policy: Owner, peer: Write),
    route!("POST /api/worktrees/push", Stream(worktrees::push), policy: Owner, peer: Write),
    route!("GET /api/sessions/{id}/git", Stream(worktrees::session::status), peer: Read, session: true),
    route!("POST /api/sessions/{id}/git/commit", Stream(worktrees::session::commit), peer: Write, session: true),
    route!("POST /api/sessions/{id}/git/pr", Stream(worktrees::session::pull_request), peer: Write, session: true),
    route!("POST /api/sessions/{id}/git/merge", Stream(worktrees::session::merge), peer: Write, session: true),
    route!("PUT /api/worktrees/settings", Serve(worktrees::settings), policy: Owner, peer: Write),
    route!("GET /api/agent-sessions", Stream(sessions::agents::sessions), peer: Read, timeout: Timeout::Probe),
    route!("GET /api/sessions/{id}/terminal", Stream(worker::routes::terminal_socket), peer: Write, session: true, no_etag: true),
    route!("GET /api/sessions/{id}/output", Stream(worker::routes::data), peer: Read, session: true, no_etag: true),
    route!("POST /api/sessions/{id}/input", Stream(worker::routes::data), peer: Write, session: true),
    route!("GET /api/sessions/{id}/shells", Serve(worker::routes::shells), peer: Read, session: true),
    route!("POST /api/sessions/{id}/detach-shell", Serve(worker::routes::detach), peer: Write, session: true),
    route!("GET /api/sessions/{id}/blobs/{sha}", Stream(conversation::blob), peer: Read, session: true, timeout: Long),
    route!("GET /api/sessions/{id}/blobs/{sha}/held", Serve(conversation::held), peer: Read, session: true),
    route!("GET /api/sessions/{id}/outputs/{sha}", Stream(conversation::output), peer: Read, session: true, timeout: Long),
    route!("GET /api/sessions/{id}/conversation", Stream(conversation::stream), peer: Read, session: true, stream_socket: true),
    route!("GET /api/sessions/{id}/conversation/file", Serve(conversation::file), peer: Write, session: true, no_etag: true),
    route!("POST /api/sessions/{id}/conversation/blobs", Serve(conversation::upload), peer: Write, session: true, timeout: Long),
    route!("POST /api/sessions/{id}/conversation/message", Stream(conversation::message), peer: Write, session: true, timeout: Long),
    route!("POST /api/sessions/{id}/conversation/config", Stream(conversation::config), peer: Write, session: true),
    route!("POST /api/sessions/{id}/conversation/revert", Stream(worker_conversation::control), peer: Write, session: true, worker: "/revert"),
    route!("POST /api/sessions/{id}/conversation/goal", Stream(worker_conversation::control), peer: Write, session: true, worker: "/goal"),
    route!("PATCH /api/sessions/{id}/conversation/goal", Stream(conversation::control), peer: Write, session: true, worker: "/goal"),
    route!("DELETE /api/sessions/{id}/conversation/goal", Stream(conversation::control), peer: Write, session: true),
    route!("PATCH /api/sessions/{id}/conversation/queue/{queueId}", Stream(conversation::control), peer: Write, session: true, worker: "/queue/{queueId}"),
    route!("POST /api/sessions/{id}/conversation/queue/{queueId}/steer", Stream(conversation::control), peer: Write, session: true, worker: "/queue/{queueId}/steer"),
    route!("POST /api/sessions/{id}/restart", Stream(worker_conversation::restart), peer: Write, session: true, timeout: Long),
    route!("POST /api/sessions/{id}/conversation/prompt", Stream(conversation::prompt), peer: Write, session: true, timeout: Long),
    route!("POST /api/sessions/{id}/conversation/prompt/images", Stream(conversation::prompt), peer: Write, session: true),
    route!("POST /api/sessions/{id}/conversation/cancel", Stream(worker_conversation::control), peer: Write, session: true, worker: "/cancel"),
    route!("POST /api/sessions/{id}/conversation/permission", Stream(worker_conversation::control), peer: Write, session: true, worker: "/permission"),
    route!("POST /api/sessions/{id}/conversation/elicitation", Stream(worker_conversation::control), peer: Write, session: true, worker: "/elicitation"),
    route!("DELETE /api/sessions/{id}/conversation/queue/{queueId}", Stream(worker_conversation::control), peer: Write, session: true, worker: "/queue/{queueId}"),
    #[cfg(target_os = "linux")]
    route!("POST /api/sessions/{id}/conversation/launch", Serve(claude_launch::launch), session: true),
    #[cfg(target_os = "linux")]
    route!("POST /api/sessions/{id}/conversation/native-prompt", Stream(claude_launch::native_prompt), session: true),
];

// Like ServeMux, try the method first (HEAD also tries GET), then the methodless
// subtree handlers. A wrong method under /api/ therefore goes to the JSON fallback.
pub(super) struct Router(HashMap<&'static str, matchit::Router<&'static Route>>);

pub(super) static ROUTER: std::sync::LazyLock<Router> = std::sync::LazyLock::new(Router::new);

pub(super) fn stream_socket(method: &Method, url: &str) -> bool {
    method == &Method::Get
        && http::route_path(url)
            .ok()
            .and_then(|path| {
                ROUTER
                    .lookup(method.as_str(), &path)
                    .map(|(route, _)| route)
            })
            .is_some_and(|route| route.stream_socket)
}

impl Router {
    pub(super) fn new() -> Self {
        Self::build(ROUTES)
    }

    fn build(rows: &'static [Route]) -> Self {
        let mut routes = Self(HashMap::new());
        for row in rows {
            let (method, path) = row.split();
            let tree = routes.0.entry(method).or_default();
            // Go's final {name...} also matches the empty subtree root.
            if let Some((prefix, name)) = path.strip_suffix("...}").and_then(|s| s.rsplit_once('{'))
            {
                tree.insert(prefix, row).expect(row.pattern);
                tree.insert(format!("{prefix}{{*{name}}}"), row)
                    .expect(row.pattern);
                continue;
            }
            tree.insert(path, row).expect(row.pattern);
            if path.ends_with('/') {
                tree.insert(format!("{path}{{*rest}}"), row)
                    .expect(row.pattern);
            }
        }
        routes
    }

    pub(super) fn lookup<'a>(
        &'a self,
        method: &str,
        path: &'a str,
    ) -> Option<(&'static Route, matchit::Params<'a, 'a>)> {
        let method = if method == "HEAD" { "GET" } else { method };
        [method, ""].into_iter().find_map(|key| {
            let matched = self.0.get(key)?.at(path).ok()?;
            Some((*matched.value, matched.params))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restrict_local_and_peer_routes() {
        let cli = route!("GET /debug", Serve(not_found), policy: Policy::Cli);
        assert!(Caller::Cli.access(&cli, &Method::Get, false).is_ok());
        for caller in [Caller::Browser, Caller::Mcp] {
            assert!(caller.access(&cli, &Method::Get, false).is_err());
        }
        let machine = route!("GET /machine", Serve(not_found), policy: Policy::Machine, peer: Read);
        let peer = Caller::Peer {
            forwarded: false,
            account: false,
        };
        let browser = Caller::Peer {
            forwarded: true,
            account: true,
        };
        assert!(peer.access(&machine, &Method::Get, false).is_ok());
        assert!(peer.access(&machine, &Method::Head, false).is_err());
        assert!(peer.access(&machine, &Method::Get, true).is_err());
        assert!(browser.access(&machine, &Method::Get, false).is_err());
        let write = route!("POST /mesh", Serve(not_found), peer: Write, mesh_only: true);
        assert!(browser.access(&write, &Method::Post, false).is_ok());
        assert!(browser.access(&write, &Method::Post, true).is_err());
        for caller in [Caller::Cli, Caller::Browser, peer] {
            assert!(caller.access(&write, &Method::Post, false).is_err());
        }
    }

    #[test]
    fn go_wildcard_captures_the_remaining_path() {
        static ROWS: &[Route] = &[route!("GET /api/debug/pprof/{name...}", Serve(not_found))];
        let mux = Router::build(ROWS);
        let (row, params) = mux.lookup("GET", "/api/debug/pprof/profile/a").unwrap();
        assert_eq!(row.pattern, ROWS[0].pattern);
        assert_eq!(params.get("name"), Some("profile/a"));
        assert!(mux.lookup("HEAD", "/api/debug/pprof/").is_some());
        assert!(mux.lookup("GET", "/api/debug/pprofile/").is_none());
    }

    #[test]
    fn route_table_covers_mux() {
        let mux = Router::new();
        let mut patterns = Vec::new();
        for row in ROUTES {
            let (method, path) = row.split();
            let sample = path
                .split('/')
                .map(|part| {
                    if part.starts_with('{') {
                        "sample"
                    } else {
                        part
                    }
                })
                .collect::<Vec<_>>()
                .join("/");
            assert_eq!(mux.lookup(method, &sample).unwrap().0.pattern, row.pattern);
            if method == "GET" {
                assert_eq!(mux.lookup("HEAD", &sample).unwrap().0.pattern, row.pattern);
            }
            // The Linux prepared-launch endpoints are Rust-only.
            if !path.ends_with("/conversation/launch")
                && !path.ends_with("/conversation/native-prompt")
            {
                patterns.push(row.pattern);
            }
        }
        patterns.sort_unstable();
        let inventory = patterns.join("\n") + "\n";
        let golden = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/routes.txt");
        if std::env::var_os("AGENTPACK_UPDATE_HOST_INVENTORY").as_deref() == Some("1".as_ref()) {
            std::fs::write(&golden, &inventory).unwrap();
        }
        assert_eq!(std::fs::read_to_string(golden).unwrap(), inventory);
    }
}
