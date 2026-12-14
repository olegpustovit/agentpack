package registry

import (
	"context"
	"fmt"

	"github.com/olegpustovit/agentpack/internal/environment"
	base "github.com/olegpustovit/agentpack/internal/harness"
	"github.com/olegpustovit/agentpack/internal/harness/agy"
	"github.com/olegpustovit/agentpack/internal/harness/claude"
	"github.com/olegpustovit/agentpack/internal/harness/codex"
	"github.com/olegpustovit/agentpack/internal/harness/cursor"
	"github.com/olegpustovit/agentpack/internal/harness/grok"
	"github.com/olegpustovit/agentpack/internal/harness/omp"
	"github.com/olegpustovit/agentpack/internal/harness/opencode"
	"github.com/olegpustovit/agentpack/internal/hooks"
)

// Entry is everything agentpack knows about one agent. Nil fields mean the agent lacks that
// feature: Grok has no hook renderer, and only Claude, Codex and OpenCode can be probed.
type Entry struct {
	base.Harness
	Hooks  hooks.Renderer
	Login  *base.LoginSpec
	Limits func(context.Context) base.LimitSnapshot
	// Probe runs the native agent against current staging and records what it discovered.
	Probe func(context.Context, base.ProbeRequest) (environment.Receipt, error)
	// ProjectTempDir holds per-project homes outside the shared staging tree.
	ProjectTempDir func(projectRoot string) (string, error)
	// GenerationHome participates in the shared staging generation's rollback and retirement.
	GenerationHome       func(projectRoot, modeName string) (string, error)
	RetireGenerationHome func(projectRoot, modeName, stageRoot string) bool
	// PublishedOverlayManifest tracks workspace links tied to the published staging path.
	PublishedOverlayManifest func(projectRoot string) (string, error)
	// DotAgentsTempPrefix identifies temporary workspace overlay directories, which are outputs.
	DotAgentsTempPrefix string
}

func All() []Entry {
	return []Entry{
		{Harness: claude.New(), Hooks: claude.HookRenderer{}, Limits: claude.ReadLimits, Probe: claude.Probe,
			Login: &base.LoginSpec{Methods: claude.LoginMethods, Account: claude.Account, Login: claude.Login, Logout: claude.Logout, Credential: claude.CredentialFile, ValidCredential: claude.ValidCredential, Freshness: claude.Freshness, FreshnessExpires: true, Refresh: claude.RefreshCredential, ShellEnv: claude.ShellEnv}},
		{Harness: cursor.New(), Hooks: cursor.HookRenderer{}, Limits: cursor.ReadLimits, PublishedOverlayManifest: cursor.OverlayManifestPath,
			Login: &base.LoginSpec{Methods: cursor.LoginMethods, Account: cursor.Account, Login: cursor.Login, Logout: cursor.Logout, Credential: cursor.CredentialFile, ValidCredential: cursor.ValidCredential, Freshness: cursor.Freshness, FreshnessExpires: true}},
		{Harness: codex.New(), Hooks: codex.HookRenderer{}, Limits: func(ctx context.Context) base.LimitSnapshot { return codex.ReadLimits(ctx, "") }, Probe: codex.Probe, ProjectTempDir: codex.ProjectHomes,
			Login: &base.LoginSpec{Methods: codex.LoginMethods, Account: codex.Account, Login: codex.Login, Logout: codex.Logout, Credential: codex.CredentialFile, ValidCredential: codex.ValidCredential, Freshness: codex.Freshness, Refresh: codex.RefreshCredential, Lend: codex.Lend}},
		{Harness: opencode.New(), Hooks: opencode.HookRenderer{}, Limits: opencode.ReadLimits, Probe: opencode.Probe,
			// shortcut: no Freshness, OpenCode's auth.json has no token age agentpack reads; add one when a stale copy of it wins.
			Login: &base.LoginSpec{Methods: opencode.LoginMethods, Account: opencode.Account, Login: opencode.Login, Credential: opencode.CredentialFile, Borrow: opencode.Borrow}},
		{Harness: grok.New(), Limits: grok.ReadLimits, GenerationHome: grok.StagingHome, RetireGenerationHome: grok.RetireStagingHome,
			Login: &base.LoginSpec{Methods: grok.LoginMethods, Account: grok.Account, Login: grok.Login, Logout: grok.Logout, Credential: grok.CredentialFile, ValidCredential: grok.ValidCredential, Freshness: grok.Freshness, FreshnessExpires: true, Refresh: grok.RefreshCredential, Lend: grok.Lend, SyncLocalSignIn: grok.SyncLocalSignIn}},
		{Harness: agy.NewWithNative(), Hooks: agy.HookRenderer{}, Limits: agy.ReadLimits, DotAgentsTempPrefix: agy.OverlayTempPrefix,
			// shortcut: no Freshness, Antigravity's token file has no token age agentpack reads; add one when a stale copy of it wins.
			Login: &base.LoginSpec{Methods: agy.LoginMethods, Account: agy.Account, Login: agy.Login, Credential: agy.CredentialFile}},
		{Harness: omp.New(), Hooks: omp.HookRenderer{}, Limits: omp.ReadLimits,
			Login: &base.LoginSpec{Methods: omp.LoginMethods, Account: omp.Account, LocalSignedIn: omp.LocalSignedIn, Login: omp.Login, Borrow: omp.Borrow}},
	}
}

func ByTarget(target base.Target) (Entry, error) {
	for _, entry := range All() {
		if entry.Target == target {
			return entry, nil
		}
	}
	return Entry{}, fmt.Errorf("unknown harness %s", target)
}
