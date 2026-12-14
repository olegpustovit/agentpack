package gateway

import (
	"bytes"
	"cmp"
	"context"
	"crypto/sha256"
	"encoding/json"
	"errors"
	"os"
	"path/filepath"
	"time"

	"github.com/olegpustovit/agentpack/internal/harness"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/obs"
	"github.com/olegpustovit/agentpack/internal/paths"
	"github.com/olegpustovit/agentpack/internal/state"
)

// Sign-in files are small; anything larger is not one.
const agentCredentialLimit = 1 << 20

// sharedAgentCredential is one agent_credentials row. Empty Data is a sign-out made in the web UI:
// it stops sharing that sign-in without deleting other machines' files.
type sharedAgentCredential struct {
	Data     []byte `json:"data,omitempty"`
	Rev      int64  `json:"rev,omitempty"` // raised by every publish; the higher rev wins, never a clock
	Modified int64  `json:"modified"`      // publish time, Unix ms; orders rows only before a machine has a rev record
	sealed   bool
	Node     string `json:"node,omitempty"` // the publisher, or Main once it claims the row; renews while no other machine is Main
}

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
		if local, _, _ := readAgentCredential(path); local != nil && (agent.Login.ValidCredential == nil || agent.Login.ValidCredential(local)) {
			obs.Go("gateway.reload_signed_out_chats", func() {
				g.reloadSignedOutChats(context.WithoutCancel(ctx), string(agent.Target), sha256.Sum256(local))
			})
		}
	}
	g.borrowAgentCredentials(ctx)
}

// borrowAgentCredentials lets each agent use the providers another agent is signed in to, after the
// round above installed or renewed every shared sign-in.
func (g *Gateway) borrowAgentCredentials(ctx context.Context) {
	tokens := make(map[string]harness.BorrowedToken)
	for _, agent := range network.Agents {
		if agent.Login == nil || agent.Login.Lend == nil || agent.Login.Credential == nil || agent.Login.Credential() == "" {
			continue
		}
		local, modified, err := readAgentCredential(agent.Login.Credential())
		if err != nil || modified < 0 || local == nil || agent.Login.ValidCredential != nil && !agent.Login.ValidCredential(local) {
			continue
		}
		if provider, token, ok := agent.Login.Lend(local); ok {
			tokens[provider] = token
		}
	}
	for _, agent := range network.Agents {
		if agent.Login == nil || agent.Login.Borrow == nil {
			continue
		}
		wrote, err := agent.Login.Borrow(ctx, tokens)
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
	shared, err := g.sharedAgentCredential(ctx, key)
	if err != nil {
		return false, err
	}
	local, modified, err := readAgentCredential(path)
	if err != nil || modified < 0 {
		return false, err
	}
	record, known, err := g.installedAgentCredential(ctx, key)
	if err != nil {
		return false, err
	}
	localUsable, sharedUsable := local != nil, shared.Data != nil
	if valid := login.ValidCredential; valid != nil {
		localUsable = localUsable && valid(local)
		sharedUsable = sharedUsable && valid(shared.Data)
	}
	localDigest, sharedDigest := sha256.Sum256(local), sha256.Sum256(shared.Data)
	// The row moved since this machine last touched it: a higher rev, or a concurrent publish of the same rev that won.
	localChanged, sharedNewer := !bytes.Equal(localDigest[:], record.Hash), shared.Rev != record.Rev || !bytes.Equal(sharedDigest[:], record.Hash)
	signedOut := shared.Data == nil && shared.Rev > 0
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
		if mine, theirs := age(local), age(shared.Data); !mine.IsZero() && !theirs.IsZero() && mine.Before(theirs) {
			localChanged, sharedNewer = false, true
		}
	}
	same := bytes.Equal(local, shared.Data)
	switch {
	case localUsable && localChanged && !same && (!signedOut || signedIn):
		return false, g.publishAgentCredential(ctx, key, sharedAgentCredential{Data: local, Rev: shared.Rev + 1, Modified: time.Now().UnixMilli(), Node: node})
	case sharedUsable && (!localUsable || sharedNewer && !localChanged) && !same:
		if (!known || changed) && local != nil {
			if err := os.WriteFile(path+".bak", local, 0o600); err != nil {
				return false, err
			}
		}
		if installed, err := installAgentCredential(path, local, shared); !installed || err != nil {
			return false, err
		}
		return true, g.recordAgentCredential(ctx, key, shared)
	case (shared.Node == "" || login.Refresh != nil && shared.Node != node && roles.ActsAsMain(node)) && localUsable && same:
		// Main claims every row it renews, so Vault names the machine that signed in to the others;
		// any holder claims a row published before rows named their publisher. That is hours before a renewal is due, so the replicated choice settles first.
		shared.Node = node
		return false, g.publishAgentCredential(ctx, key, shared)
	case localUsable && same && (!known || localChanged || sharedNewer):
		return false, g.recordAgentCredential(ctx, key, shared)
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
		if !shared.sealed {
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

func (g *Gateway) renewAgentCredential(ctx context.Context, target harness.Target, login *harness.LoginSpec, key, path, node string, shared sharedAgentCredential, local []byte, late time.Duration, codec *vaultCodec) (bool, error) {
	renewed, err := login.Refresh(ctx, local, late)
	// Only a terminal provider refusal marks the sign-in expired: after a network error, throttle,
	// or outage the token may still work. Report the first refusal once; later rounds skip it.
	var refused harness.RefreshRefused
	if errors.As(err, &refused) {
		g.refreshFailed.Store(signInRevision{key, shared.Rev}, time.Now())
		return false, err
	} else if err == nil {
		g.refreshFailed.Delete(signInRevision{key, shared.Rev})
	}
	if renewed == nil || err != nil {
		return false, err
	}
	// The old refresh token is spent: keep the new one locally even if publishing fails, and
	// in the table even if the file write fails; the next round reconciles either. The file goes
	// first, so a crash between the two never publishes the spent token as a new sign-in.
	credential := sharedAgentCredential{Data: renewed, Rev: shared.Rev + 1, Modified: time.Now().UnixMilli(), Node: node}
	installed, installErr := installAgentCredential(path, local, credential)
	publishErr := g.persistAgentCredential(ctx, key, credential, codec)
	if installErr != nil {
		// The spent file stays recorded as unchanged, so the next round installs the renewal instead of publishing it.
		return false, errors.Join(publishErr, installErr, g.recordAgentCredential(ctx, key, sharedAgentCredential{Data: local, Rev: credential.Rev}))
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

func (g *Gateway) recordAgentCredential(ctx context.Context, key string, credential sharedAgentCredential) error {
	digest := sha256.Sum256(credential.Data)
	return g.store.Credentials().RecordAgentInstall(ctx, key, digest[:], credential.Rev)
}

func (g *Gateway) sharedAgentCredential(ctx context.Context, key string) (sharedAgentCredential, error) {
	var shared sharedAgentCredential
	value, sealed, err := g.store.Credentials().Agent(ctx, key, false)
	if err != nil || value == nil {
		return shared, err
	}
	if !sealed {
		err = json.Unmarshal(value, &shared)
		return shared, err
	}
	err = g.withVaultReader(func(codec vaultCodec) error {
		var err error
		_, shared, err = openSealedAgent(codec, key, value)
		return err
	})
	return shared, err
}

func (g *Gateway) publishAgentCredential(ctx context.Context, key string, credential sharedAgentCredential) error {
	return g.withVaultWriter(ctx, func(codec *vaultCodec) error {
		return g.persistAgentCredential(ctx, key, credential, codec)
	})
}

func (g *Gateway) persistAgentCredential(ctx context.Context, key string, credential sharedAgentCredential, codec *vaultCodec) error {
	value, err := json.Marshal(credential)
	if err != nil {
		return err
	}
	var seal func([]byte) ([]byte, error)
	if codec != nil {
		seal = func(previous []byte) ([]byte, error) {
			return sealAgent(*codec, key, previous, credential)
		}
	}
	if err = g.store.Credentials().PublishAgent(ctx, key, value, seal); err != nil || credential.Data == nil {
		// A sign-out keeps the record of the file this machine holds, so that file is not republished.
		return err
	}
	return g.recordAgentCredential(ctx, key, credential)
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
	shared, err := g.sharedAgentCredential(ctx, key)
	if err != nil {
		return err
	}
	return g.withVaultWriter(ctx, func(codec *vaultCodec) error {
		if shared.sealed && codec == nil {
			return errVaultWriteFence
		}
		if logout != nil {
			if err := logout(ctx); err != nil {
				return err
			}
		}
		return g.persistAgentCredential(ctx, key, sharedAgentCredential{Rev: shared.Rev + 1, Modified: time.Now().UnixMilli()}, codec)
	})
}

// readAgentCredential returns nil for a missing file, and a negative time for a file to leave alone
// this round: not a sign-in file, or (every sign-in file being JSON) one the agent is still writing.
func readAgentCredential(path string) ([]byte, int64, error) {
	info, err := os.Stat(path)
	if errors.Is(err, os.ErrNotExist) {
		return nil, 0, nil
	}
	if err != nil {
		return nil, -1, err
	}
	if !info.Mode().IsRegular() || info.Size() > agentCredentialLimit {
		return nil, -1, nil
	}
	data, err := os.ReadFile(path)
	if err != nil || !json.Valid(data) {
		return nil, -1, err
	}
	return data, info.ModTime().UnixMilli(), nil
}

// installAgentCredential replaces the file atomically unless the agent rewrote it since this round
// read expected: its newer token wins, and the next round shares it.
func installAgentCredential(path string, expected []byte, credential sharedAgentCredential) (bool, error) {
	if err := os.MkdirAll(filepath.Dir(path), 0o700); err != nil {
		return false, err
	}
	current, err := os.ReadFile(path)
	if err != nil && !errors.Is(err, os.ErrNotExist) {
		return false, err
	}
	if !bytes.Equal(current, expected) {
		return false, nil
	}
	return true, paths.WriteAtomic(path, credential.Data, 0o600)
}
