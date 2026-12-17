package gateway

import (
	"bytes"
	"cmp"
	"context"
	"errors"
	"path/filepath"
	"time"

	"github.com/olegpustovit/agentpack/internal/harness"
	"github.com/olegpustovit/agentpack/internal/native"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/obs"
	"github.com/olegpustovit/agentpack/internal/paths"
	"github.com/olegpustovit/agentpack/internal/state"
)

// installedCredential is what this machine last installed or published for a key (local, not replicated).
type installedCredential struct {
	Hash []byte
	Rev  int64
}

// signInRevision names one published sign-in; a newer one starts without the old one's failure.
type signInRevision struct {
	key string
	rev int64
}

func agentCredentialKey(target harness.Target, path string) string {
	return string(target) + "/" + filepath.Base(path)
}

// runAgentCredentials shares agent sign-ins across the mesh: an agent signed in on any machine is
// signed in on all of them.
func (g *Gateway) runAgentCredentials(ctx context.Context, interval time.Duration) {
	if !g.ownsAgentCredentials(ctx, "agent_credentials") {
		return
	}
	ticker := time.NewTicker(interval)
	defer ticker.Stop()
	for {
		g.noticeWake()
		g.syncAgentCredentials(ctx, "")
		select {
		case <-ctx.Done():
			return
		case <-ticker.C:
		case <-g.signInWake:
		}
	}
}

var errTemporaryHome = errors.New("a gateway in a temporary home leaves the user's agent sign-ins alone")

// ownsAgentCredentials keeps a test or fixture gateway from renewing, publishing, lending or
// replacing the sign-ins under the user's home, and from renewing replicated MCP tokens.
func (g *Gateway) ownsAgentCredentials(ctx context.Context, name string) bool {
	if paths.OwnsAgentCredentials(g.options.Home) {
		return true
	}
	_, event := obs.Start(ctx, "gateway", name)
	event.Fail(errTemporaryHome)
	event.End()
	return false
}

// syncAgentCredentials runs one round for every agent. signedIn names the agent just signed in
// through the web UI, the only way to resume sharing after a web UI sign-out.
func (g *Gateway) syncAgentCredentials(ctx context.Context, signedIn string) {
	g.credentialsMu.Lock()
	defer g.credentialsMu.Unlock()
	node, err := g.store.NodeID(ctx)
	if err != nil {
		_, event := obs.Start(ctx, "gateway", "agent_credentials")
		event.Fail(err)
		event.End()
		return
	}
	for _, agent := range network.Agents {
		if agent.Login == nil || agent.Login.Credential == nil {
			continue
		}
		path := agent.Login.Credential()
		if path == "" || string(agent.Target) != signedIn && paths.RequiresUserAccess(path) {
			continue
		}
		installed, err := g.syncAgentCredential(ctx, agent.Target, agent.Login, path, node, string(agent.Target) == signedIn)
		if err != nil && ctx.Err() == nil {
			_, event := obs.Start(ctx, "gateway", "agent_credentials")
			event.Set("harness", string(agent.Target))
			event.Fail(err)
			event.End()
		}
		if installed {
			g.agents.forget()
		}
		// The chats here that waited for a sign-in continue on the one this machine now holds.
		if local, _, _ := native.ReadAgentSignIn(path); local.Valid(agent.Login.ValidCredential) {
			digest := local.Digest()
			obs.Go("gateway.reload_signed_out_chats", func() {
				g.reloadSignedOutChats(context.WithoutCancel(ctx), string(agent.Target), digest)
			})
		}
	}
	g.borrowAgentCredentials(ctx)
}

// borrowAgentCredentials lets each agent use the providers another agent is signed in to, after the
// round above installed or renewed every shared sign-in.
func (g *Gateway) borrowAgentCredentials(ctx context.Context) {
	var loans native.AgentCredentialLoans
	for _, agent := range network.Agents {
		login := agent.Login
		if login == nil || login.Lend == nil || login.Credential == nil {
			continue
		}
		if path := login.Credential(); path != "" {
			loans.AddLocal(path, login.ValidCredential, login.Lend)
		}
	}
	for _, agent := range network.Agents {
		login := agent.Login
		if login == nil {
			continue
		}
		var wrote bool
		var err error
		switch {
		case login.Borrow != nil:
			wrote, err = login.Borrow(ctx, loans)
		case login.SyncLocalSignIn != nil:
			wrote, err = login.SyncLocalSignIn(ctx)
		default:
			continue
		}
		if err != nil && ctx.Err() == nil {
			_, event := obs.Start(ctx, "gateway", "agent_borrow")
			event.Set("harness", string(agent.Target))
			event.Fail(err)
			event.End()
		}
		if wrote {
			g.agents.forget()
		}
	}
}

// syncAgentCredential publishes the local file when it changed since this machine last installed or
// published it, installs the shared one when its rev is higher and the local file is unchanged, and
// renews the shared one ahead of the agent when this machine is its renewer. After a web UI sign-out
// nothing is published until signedIn. It reports whether it replaced the local file.
func (g *Gateway) syncAgentCredential(ctx context.Context, target harness.Target, login *harness.LoginSpec, path, node string, signedIn bool) (bool, error) {
	key := agentCredentialKey(target, path)
	shared, sealed, err := g.sharedAgentSignIn(ctx, key)
	if err != nil {
		return false, err
	}
	local, readable, err := native.ReadAgentSignIn(path)
	if err != nil || !readable {
		return false, err
	}
	record, known, err := g.installedAgentCredential(ctx, key)
	if err != nil {
		return false, err
	}
	localUsable, sharedUsable := local.Valid(login.ValidCredential), shared.Valid(login.ValidCredential)
	localDigest, sharedDigest := local.Digest(), shared.Digest()
	// The row moved since this machine last touched it: a higher rev, or a concurrent publish of the same rev that won.
	localChanged, sharedNewer := !bytes.Equal(localDigest[:], record.Hash), shared.Rev != record.Rev || !bytes.Equal(sharedDigest[:], record.Hash)
	signedOut := !shared.Present() && shared.Rev > 0
	roles, err := g.store.Main(ctx)
	if err != nil {
		return false, err
	}
	if !known {
		// First sight of this key here: a shared sign-in wins (file times from different clocks cannot
		// order the copies), and the local file is published only when nothing is shared.
		localChanged, sharedNewer = !sharedUsable && !signedOut, sharedUsable
	}
	localChanged = localChanged || signedIn
	changed := localChanged // for .bak
	// A changed file whose token is older than the shared one is stale (restored, or left from before
	// a sleep): install the shared one instead. Token age never promotes a file.
	if age := login.Freshness; age != nil && localChanged && !signedIn && !signedOut && localUsable && sharedUsable {
		if mine, theirs := local.Freshness(age), shared.Freshness(age); !mine.IsZero() && !theirs.IsZero() && mine.Before(theirs) {
			localChanged, sharedNewer = false, true
		}
	}
	same := local.Same(shared)
	switch {
	case localUsable && localChanged && !same && (!signedOut || signedIn):
		local.Rev, local.Modified, local.Node = shared.Rev+1, time.Now().UnixMilli(), node
		return false, g.publishAgentSignIn(ctx, key, local)
	case sharedUsable && (!localUsable || sharedNewer && !localChanged) && !same:
		if installed, err := shared.Install(path, local, !known || changed); !installed || err != nil {
			return false, err
		}
		return true, g.recordAgentSignIn(ctx, key, shared)
	case (shared.Node == "" || login.Refresh != nil && shared.Node != node && roles.ActsAsMain(node)) && localUsable && same:
		// Main claims every row it renews, so Vault names the machine that signed in to the others;
		// any holder claims a row published before rows named their publisher. That is hours before a renewal is due, so the replicated choice settles first.
		shared.Node = node
		return false, g.publishAgentSignIn(ctx, key, shared)
	case localUsable && same && (!known || localChanged || sharedNewer):
		return false, g.recordAgentSignIn(ctx, key, shared)
	// The renewer (Main when there is one, else the publisher) renews when due; every other holder
	// takes over in turn once the renewer is that late, so a machine that is off or failing never
	// leaves the token to the agent's own refresh, which every machine would spend at once.
	case login.Refresh != nil && localUsable && same && g.CaughtUp():
		if _, failed := g.refreshFailed.Load(signInRevision{key, shared.Rev}); failed {
			return false, nil // first refusal already recorded; Vault shows expired until a new sign-in
		}
		late, err := g.renewalTurn(ctx, roles, shared.Node, node)
		if err != nil {
			return false, err
		}
		// Hold the write fence before a provider can invalidate the saved token.
		ctx := context.WithoutCancel(ctx)
		if err := g.requireUnstagedVaultProvider(ctx); err != nil {
			return false, err
		}
		if !sealed {
			return g.renewAgentCredential(ctx, target, login, key, path, node, shared, local, late, nil)
		}
		var installed bool
		err = g.withVaultWriter(ctx, func(codec *vaultCodec) error {
			if codec == nil {
				return errVaultWriteFence
			}
			var err error
			installed, err = g.renewAgentCredential(ctx, target, login, key, path, node, shared, local, late, codec)
			return err
		})
		return installed, err
	}
	return false, nil
}

func (g *Gateway) renewAgentCredential(ctx context.Context, target harness.Target, login *harness.LoginSpec, key, path, node string, shared, local native.AgentSignIn, late time.Duration, codec *vaultCodec) (bool, error) {
	renewed, err := local.Refresh(ctx, login.Refresh, late)
	// Only a terminal provider refusal marks the sign-in expired: after a network error, throttle,
	// or outage the token may still work. Report the first refusal once; later rounds skip it.
	var refused harness.RefreshRefused
	if errors.As(err, &refused) {
		g.refreshFailed.Store(signInRevision{key, shared.Rev}, time.Now())
		return false, err
	} else if err == nil {
		g.refreshFailed.Delete(signInRevision{key, shared.Rev})
	}
	if !renewed.Present() || err != nil {
		return false, err
	}
	// The old refresh token is spent: keep the new one locally even if publishing fails, and
	// in the table even if the file write fails; the next round reconciles either. The file goes
	// first, so a crash between the two never publishes the spent token as a new sign-in.
	renewed.Rev, renewed.Modified, renewed.Node = shared.Rev+1, time.Now().UnixMilli(), node
	installed, installErr := renewed.Install(path, local, false)
	publishErr := g.persistAgentSignIn(ctx, key, renewed, codec)
	if installErr != nil {
		// The spent file stays recorded as unchanged, so the next round installs the renewal instead of publishing it.
		local.Rev = renewed.Rev
		return false, errors.Join(publishErr, installErr, g.recordAgentSignIn(ctx, key, local))
	}
	_, event := obs.Start(ctx, "gateway", "agent_renewal")
	event.Set("harness", string(target))
	event.Set("late", late.String())
	event.End()
	return installed, publishErr
}

// Each machine after the renewer waits one more step past the due time. Six machines take 25
// minutes, inside Claude Code's 55 between agentpack's renewal and its own.
const renewalStep = 5 * time.Minute

// renewalTurn is how long past due this machine waits before renewing: nothing for the renewer,
// then a step per machine before it in node order. A renewal publishes its machine as the renewer.
func (g *Gateway) renewalTurn(ctx context.Context, roles state.MainState, publisher, node string) (time.Duration, error) {
	renewer := cmp.Or(roles.MainNode, publisher)
	if renewer == node && (roles.MainNode == "" || roles.ActsAsMain(node)) {
		return 0, nil
	}
	nodes, err := g.store.Mesh().Nodes(ctx)
	if err != nil {
		return 0, err
	}
	turn := 1
	for _, other := range nodes {
		if other.ID == node {
			break
		}
		if other.ID != renewer {
			turn++
		}
	}
	return time.Duration(turn) * renewalStep, nil
}

func (g *Gateway) installedAgentCredential(ctx context.Context, key string) (installedCredential, bool, error) {
	var record installedCredential
	var ok bool
	var err error
	record.Hash, record.Rev, ok, err = g.store.Credentials().AgentInstall(ctx, key)
	return record, ok, err
}

func (g *Gateway) recordAgentSignIn(ctx context.Context, key string, credential native.AgentSignIn) error {
	digest := credential.Digest()
	return g.store.Credentials().RecordAgentInstall(ctx, key, digest[:], credential.Rev)
}

func (g *Gateway) sharedAgentSignIn(ctx context.Context, key string) (native.AgentSignIn, bool, error) {
	return g.store.Credentials().LoadAgentSignIn(ctx, key, func(value []byte) (native.AgentSignIn, error) {
		var shared native.AgentSignIn
		err := g.withVaultReader(func(codec vaultCodec) error {
			var err error
			_, shared, err = openSealedAgent(codec, key, value)
			return err
		})
		return shared, err
	})
}

func (g *Gateway) publishAgentSignIn(ctx context.Context, key string, credential native.AgentSignIn) error {
	return g.withVaultWriter(ctx, func(codec *vaultCodec) error {
		return g.persistAgentSignIn(ctx, key, credential, codec)
	})
}

func (g *Gateway) persistAgentSignIn(ctx context.Context, key string, credential native.AgentSignIn, codec *vaultCodec) error {
	var seal func([]byte) ([]byte, error)
	if codec != nil {
		seal = func(previous []byte) ([]byte, error) {
			return sealAgent(*codec, key, previous, credential)
		}
	}
	if err := g.store.Credentials().PublishAgentSignIn(ctx, key, credential, seal); err != nil || !credential.Present() {
		// A sign-out keeps the record of the file this machine holds, so that file is not republished.
		return err
	}
	return g.recordAgentSignIn(ctx, key, credential)
}

// stopSharingAgentCredential publishes a newer signed-out row. An explicit
// sign-in is required before a machine can publish a file it still holds.
func (g *Gateway) stopSharingAgentCredential(ctx context.Context, target harness.Target, login *harness.LoginSpec, logout func(context.Context) error) error {
	if logout != nil {
		if err := g.requireUnstagedVaultProvider(ctx); err != nil {
			return err
		}
	}
	if login.Credential == nil || login.Credential() == "" {
		if logout != nil {
			return logout(ctx)
		}
		return nil
	}
	g.credentialsMu.Lock()
	defer g.credentialsMu.Unlock()
	key := agentCredentialKey(target, login.Credential())
	shared, sealed, err := g.sharedAgentSignIn(ctx, key)
	if err != nil {
		return err
	}
	return g.withVaultWriter(ctx, func(codec *vaultCodec) error {
		if sealed && codec == nil {
			return errVaultWriteFence
		}
		if logout != nil {
			if err := logout(ctx); err != nil {
				return err
			}
		}
		return g.persistAgentSignIn(ctx, key, native.AgentSignIn{Rev: shared.Rev + 1, Modified: time.Now().UnixMilli()}, codec)
	})
}
