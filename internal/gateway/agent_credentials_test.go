package gateway

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io/fs"
	"maps"
	"net/http"
	"os"
	"path/filepath"
	"runtime"
	"strings"
	"sync/atomic"
	"testing"
	"time"

	"github.com/olegpustovit/agentpack/internal/harness"
	"github.com/olegpustovit/agentpack/internal/harness/registry"
	"github.com/olegpustovit/agentpack/internal/native"
	"github.com/olegpustovit/agentpack/internal/network"
)

// The original row type also supplies fixtures for the pre-existing wire format.
type sharedAgentCredential struct {
	Data     []byte `json:"data,omitempty"`
	Rev      int64  `json:"rev,omitempty"`
	Modified int64  `json:"modified"`
	Node     string `json:"node,omitempty"`
	sealed   bool
}

func (c sharedAgentCredential) signIn() (native.AgentSignIn, error) {
	value, err := json.Marshal(c)
	if err != nil {
		return native.AgentSignIn{}, err
	}
	return native.DecodeAgentSignIn(value)
}

func (g *Gateway) sharedAgentCredential(ctx context.Context, key string) (sharedAgentCredential, error) {
	signIn, sealed, err := g.sharedAgentSignIn(ctx, key)
	fixture := sharedAgentCredential{Rev: signIn.Rev, Modified: signIn.Modified, Node: signIn.Node, sealed: sealed}
	signIn.Inspect(func(value []byte) { fixture.Data = value })
	return fixture, err
}

func (g *Gateway) publishAgentCredential(ctx context.Context, key string, fixture sharedAgentCredential) error {
	signIn, err := fixture.signIn()
	if err != nil {
		return err
	}
	return g.publishAgentSignIn(ctx, key, signIn)
}

func (g *Gateway) recordAgentCredential(ctx context.Context, key string, fixture sharedAgentCredential) error {
	signIn, err := fixture.signIn()
	if err != nil {
		return err
	}
	return g.recordAgentSignIn(ctx, key, signIn)
}

// The newest sign-in file wins across nodes, and a web UI sign-out stops sharing without deleting files.
func TestAgentCredentialsShareTheNewestSignIn(t *testing.T) {
	home := t.TempDir()
	path := filepath.Join(home, "agy", "token")
	saved := network.Agents
	t.Cleanup(func() { network.Agents = saved })
	renewals := 0
	agentRewrite := "" // the agent writes this file while a renewal is in flight
	network.Agents = []registry.Entry{{Harness: harness.Harness{Target: harness.Agy}, Login: &harness.LoginSpec{Credential: func() string { return path }, Refresh: func(_ context.Context, data []byte, late time.Duration) ([]byte, error) {
		if late > 0 || !strings.HasPrefix(string(data), `{"renew"`) {
			return nil, nil // not due
		}
		renewals++
		if agentRewrite != "" {
			if err := os.WriteFile(path, []byte(agentRewrite), 0o600); err != nil {
				return nil, err
			}
		}
		return []byte(`{"renewed":1}`), nil
	}}}}
	g, _ := identityGateway(t, home, nil)
	ctx := context.Background()
	write := func(data string, modified time.Time) {
		t.Helper()
		if err := os.MkdirAll(filepath.Dir(path), 0o700); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(path, []byte(data), 0o600); err != nil {
			t.Fatal(err)
		}
		if err := os.Chtimes(path, modified, modified); err != nil {
			t.Fatal(err)
		}
	}
	read := func() string {
		data, _ := os.ReadFile(path)
		return string(data)
	}
	shared := func() sharedAgentCredential {
		t.Helper()
		credential, err := g.sharedAgentCredential(ctx, "agy/token")
		if err != nil {
			t.Fatal(err)
		}
		return credential
	}
	// peerPublish writes the row as replication would, leaving this machine's install record alone.
	peerPublish := func(credential sharedAgentCredential) error {
		value, _ := json.Marshal(credential)
		_, err := g.store.DB.Exec("INSERT INTO agent_credentials(key,value) VALUES ('agy/token',?) ON CONFLICT(key) DO UPDATE SET value=excluded.value", string(value))
		return err
	}
	base := time.Now().Add(-time.Hour).Truncate(time.Millisecond)
	future := time.Now().Add(24 * time.Hour).UnixMilli() // a peer whose clock runs a day ahead

	write(`{"a":1}`, base)
	g.syncAgentCredentials(ctx, "")
	if got := shared(); string(got.Data) != `{"a":1}` || got.Rev != 1 {
		t.Fatalf("local sign-in not published: %+v", got)
	}

	// A machine without the file gets it.
	os.Remove(path)
	g.syncAgentCredentials(ctx, "")
	if info, err := os.Stat(path); read() != `{"a":1}` || err != nil || (runtime.GOOS != "windows" && info.Mode().Perm() != 0o600) {
		t.Fatalf("shared sign-in not installed: %q %v", read(), err)
	}

	// A peer's later revision replaces this one, whatever its clock says.
	if err := peerPublish(sharedAgentCredential{Data: []byte(`{"b":2}`), Rev: 2, Modified: future}); err != nil {
		t.Fatal(err)
	}
	g.syncAgentCredentials(ctx, "")
	if read() != `{"b":2}` {
		t.Fatalf("newer peer sign-in not installed: %q", read())
	}
	// A local sign-in made afterwards is published, though its file time is older than the peer's row.
	write(`{"c":3}`, base)
	g.syncAgentCredentials(ctx, "")
	if got := shared(); string(got.Data) != `{"c":3}` || got.Rev != 3 || read() != `{"c":3}` {
		t.Fatalf("local sign-in was overwritten by a future-dated row: %+v %q", got, read())
	}
	g.syncAgentCredentials(ctx, "")
	if got := shared(); got.Rev != 3 {
		t.Fatalf("unchanged sign-in republished: %+v", got)
	}

	// Only the machine that published a sign-in renews it, so a rotating token is spent once.
	if err := peerPublish(sharedAgentCredential{Data: []byte(`{"renew":1}`), Rev: 4, Node: "peer"}); err != nil {
		t.Fatal(err)
	}
	g.syncAgentCredentials(ctx, "") // installs the peer's
	g.syncAgentCredentials(ctx, "") // and leaves its renewal to the peer
	if renewals != 0 || read() != `{"renew":1}` {
		t.Fatalf("renewed a peer's sign-in: %d %q", renewals, read())
	}
	write(`{"renew":2}`, base)
	g.syncAgentCredentials(ctx, "") // publishes its own
	g.syncAgentCredentials(ctx, "") // and renews it
	if got := shared(); renewals != 1 || read() != `{"renewed":1}` || string(got.Data) != `{"renewed":1}` || got.Rev != 6 {
		t.Fatalf("own sign-in not renewed: %d %q %+v", renewals, read(), got)
	}

	// A row without a publisher is adopted by a machine holding the same file.
	if err := peerPublish(sharedAgentCredential{Data: []byte(`{"renewed":1}`), Rev: shared().Rev}); err != nil {
		t.Fatal(err)
	}
	g.syncAgentCredentials(ctx, "")
	if got := shared(); got.Node == "" || string(got.Data) != `{"renewed":1}` {
		t.Fatalf("unowned sign-in not adopted: %+v", got)
	}

	// A file the agent is still writing is left alone.
	write(`{"d":`, base)
	g.syncAgentCredentials(ctx, "")
	if read() != `{"d":` {
		t.Fatalf("half-written file was replaced: %q", read())
	}

	// After a sign-out, the file a machine still holds is neither republished nor removed, nor is
	// a later change to it (an agent rotating its token looks the same as a CLI sign-in);
	// only a web UI sign-in shares again.
	if err := g.stopSharingAgentCredential(ctx, network.Agents[0].Target, network.Agents[0].Login, nil); err != nil {
		t.Fatal(err)
	}
	write(`{"renewed":1}`, base)
	g.syncAgentCredentials(ctx, "")
	if got := shared(); got.Data != nil || read() != `{"renewed":1}` {
		t.Fatalf("sign-out did not stop sharing: %+v %q", got, read())
	}
	write(`{"rotated":1}`, base)
	g.syncAgentCredentials(ctx, "")
	if got := shared(); got.Data != nil {
		t.Fatalf("a rotated token undid the sign-out: %+v", got)
	}
	write(`{"e":5}`, base)
	g.syncAgentCredentials(ctx, string(harness.Agy))
	if got := shared(); string(got.Data) != `{"e":5}` {
		t.Fatalf("web sign-in after sign-out not shared: %+v", got)
	}

	// On first sight the shared sign-in wins over a local file whatever the clocks say; the local one is kept.
	forget := func() {
		t.Helper()
		if _, err := g.store.DB.Exec("DELETE FROM agent_credential_installs"); err != nil {
			t.Fatal(err)
		}
	}
	forget()
	write(`{"stale":1}`, time.Now().Add(48*time.Hour))
	g.syncAgentCredentials(ctx, "")
	backup, _ := os.ReadFile(path + ".bak")
	if got := shared(); read() != `{"e":5}` || string(got.Data) != `{"e":5}` || string(backup) != `{"stale":1}` {
		t.Fatalf("first sight published a stale file: shared %+v local %q backup %q", got, read(), backup)
	}
	// And a machine first seeing a sign-out keeps its file to itself.
	if err := g.stopSharingAgentCredential(ctx, network.Agents[0].Target, network.Agents[0].Login, nil); err != nil {
		t.Fatal(err)
	}
	forget()
	g.syncAgentCredentials(ctx, "")
	if got := shared(); got.Data != nil || read() != `{"e":5}` {
		t.Fatalf("first sight republished after a sign-out: %+v %q", got, read())
	}

	// A token the agent writes while this machine renews is kept, not overwritten, and shared next round.
	write(`{"renew":3}`, base)
	g.syncAgentCredentials(ctx, string(harness.Agy)) // a web sign-in here publishes it
	agentRewrite = `{"agent":1}`
	g.syncAgentCredentials(ctx, "") // renews, but the agent rewrote the file meanwhile
	agentRewrite = ""
	if read() != `{"agent":1}` {
		t.Fatalf("renewal overwrote the agent's newer token: %q", read())
	}
	g.syncAgentCredentials(ctx, "")
	if got := shared(); string(got.Data) != `{"agent":1}` {
		t.Fatalf("the agent's newer token was not shared: %+v", got)
	}
}

func TestCursorSharingSkipsAnExpiredLoginAndInstallsAReplacement(t *testing.T) {
	g, _ := identityGateway(t, t.TempDir(), nil)
	ctx := t.Context()
	agent, err := registry.ByTarget(harness.Cursor)
	if err != nil {
		t.Fatal(err)
	}
	if agent.Login.Credential == nil || agent.Login.ValidCredential == nil {
		t.Fatal("Cursor credential sharing is not registered")
	}
	path := filepath.Join(t.TempDir(), "auth.json")
	expired := []byte(`{"accessToken":"header.eyJleHAiOjF9.signature","refreshToken":"fixture"}`)
	if err := os.WriteFile(path, expired, 0o600); err != nil {
		t.Fatal(err)
	}
	if installed, err := g.syncAgentCredential(ctx, agent.Target, agent.Login, path, "local", false); installed || err != nil {
		t.Fatalf("expired local login: installed=%v err=%v", installed, err)
	}
	const key = "cursor/auth.json"
	if shared, err := g.sharedAgentCredential(ctx, key); err != nil || shared.Data != nil {
		t.Fatalf("expired login was shared: rev=%d err=%v", shared.Rev, err)
	}
	valid := []byte(`{"accessToken":"fixture","refreshToken":"fixture"}`)
	if err := g.publishAgentCredential(ctx, key, sharedAgentCredential{Data: valid, Rev: 1, Node: "another-machine"}); err != nil {
		t.Fatal(err)
	}
	if installed, err := g.syncAgentCredential(ctx, agent.Target, agent.Login, path, "local", false); !installed || err != nil {
		t.Fatalf("usable shared login: installed=%v err=%v", installed, err)
	}
	if got, err := os.ReadFile(path); err != nil || string(got) != string(valid) {
		t.Fatalf("shared credential mismatch: %v", err)
	}
}

// credentialRow reads and writes one agent_credentials row as this gateway and a peer would.
func credentialRow(t *testing.T, g *Gateway, key string) (read func() sharedAgentCredential, peerPublish func(sharedAgentCredential)) {
	t.Helper()
	read = func() sharedAgentCredential {
		t.Helper()
		credential, err := g.sharedAgentCredential(t.Context(), key)
		if err != nil {
			t.Fatal(err)
		}
		return credential
	}
	peerPublish = func(credential sharedAgentCredential) {
		t.Helper()
		value, _ := json.Marshal(credential)
		if _, err := g.store.DB.Exec("INSERT INTO agent_credentials(key,value) VALUES (?,?) ON CONFLICT(key) DO UPDATE SET value=excluded.value", key, string(value)); err != nil {
			t.Fatal(err)
		}
	}
	return read, peerPublish
}

func claudeToken(account string, expires int) []byte {
	return fmt.Appendf(nil, `{"claudeAiOauth":{"accessToken":%q,"expiresAt":%d}}`, account, expires)
}

func writeCredential(t *testing.T, path string, data []byte) {
	t.Helper()
	if err := os.WriteFile(path, data, 0o600); err != nil {
		t.Fatal(err)
	}
}

func TestAgentCredentialAStaleFileDoesNotWin(t *testing.T) {
	g, _ := identityGateway(t, t.TempDir(), nil)
	ctx := t.Context()
	agent, err := registry.ByTarget(harness.Claude)
	if err != nil {
		t.Fatal(err)
	}
	agent.Login.Refresh = nil
	path := filepath.Join(t.TempDir(), ".credentials.json")
	shared, peerPublish := credentialRow(t, g, "claude/.credentials.json")
	sync := func(signedIn bool) {
		t.Helper()
		if _, err := g.syncAgentCredential(ctx, agent.Target, agent.Login, path, "local", signedIn); err != nil {
			t.Fatal(err)
		}
	}
	expect := func(step, local, row string) {
		t.Helper()
		got, _ := os.ReadFile(path)
		if string(got) != local || string(shared().Data) != row {
			t.Fatalf("%s: local %s row %s", step, got, shared().Data)
		}
	}
	backup := func(want []byte) {
		t.Helper()
		if got, err := os.ReadFile(path + ".bak"); string(got) != string(want) {
			t.Fatalf("backup %s, want %s: %v", got, want, err)
		}
	}
	current, stale, fresh := claudeToken("a", 2000), claudeToken("a", 1000), claudeToken("a", 3000)

	writeCredential(t, path, current)
	sync(false)
	expect("first publish", string(current), string(current))

	// A changed but older file is stale: the shared sign-in is installed and the file kept.
	writeCredential(t, path, stale)
	sync(false)
	expect("stale file", string(current), string(current))
	backup(stale)
	if rev := shared().Rev; rev != 1 {
		t.Fatalf("stale file raised the revision to %d", rev)
	}
	writeCredential(t, path, fresh)
	sync(false)
	expect("newer file", string(fresh), string(fresh))

	// Token age never promotes: an unchanged file with a later expiry takes another account's newer row,
	other := claudeToken("b", 2500)
	peerPublish(sharedAgentCredential{Data: other, Rev: shared().Rev + 1, Node: "peer"})
	sync(false)
	expect("peer's newer row", string(other), string(other))
	// and on first sight the shared row wins.
	later := claudeToken("c", 9000)
	writeCredential(t, path, later)
	if _, err := g.store.DB.Exec("DELETE FROM agent_credential_installs"); err != nil {
		t.Fatal(err)
	}
	sync(false)
	expect("first sight", string(other), string(other))
	backup(later)

	// A web sign-in is published whatever its expiry says, and sign-out still stops sharing.
	web := claudeToken("d", 100)
	writeCredential(t, path, web)
	sync(true)
	expect("web sign-in", string(web), string(web))
	if err := g.stopSharingAgentCredential(ctx, agent.Target, agent.Login, nil); err != nil {
		t.Fatal(err)
	}
	writeCredential(t, path, later)
	sync(false)
	expect("signed out", string(later), "")
	sync(true)
	expect("signed in again", string(later), string(later))
}

func TestAgentCredentialAnEmptyFileIsNeverPublished(t *testing.T) {
	g, _ := identityGateway(t, t.TempDir(), nil)
	for _, target := range []harness.Target{harness.Claude, harness.Codex} {
		agent, err := registry.ByTarget(target)
		if err != nil {
			t.Fatal(err)
		}
		path := filepath.Join(t.TempDir(), "auth.json")
		writeCredential(t, path, []byte(`{}`))
		for _, signedIn := range []bool{false, true} {
			if _, err := g.syncAgentCredential(t.Context(), agent.Target, agent.Login, path, "local", signedIn); err != nil {
				t.Fatal(err)
			}
		}
		shared, _ := credentialRow(t, g, string(target)+"/auth.json")
		if got := shared(); got.Data != nil || got.Rev != 0 {
			t.Fatalf("%s published an empty sign-in: rev %d", target, got.Rev)
		}
	}
}

// A renewal already sent survives a shutdown, and one whose file write fails is installed later.
func TestAgentCredentialRenewalSurvivesShutdownAndAFailedWrite(t *testing.T) {
	g, _ := identityGateway(t, t.TempDir(), nil)
	path := filepath.Join(t.TempDir(), "token")
	var renew func() []byte
	agent := registry.Entry{Harness: harness.Harness{Target: harness.Agy}, Login: &harness.LoginSpec{Refresh: func(ctx context.Context, _ []byte, late time.Duration) ([]byte, error) {
		if renew == nil || late > 0 {
			return nil, nil
		}
		renewed := renew()
		return renewed, ctx.Err()
	}}}
	shared, _ := credentialRow(t, g, "agy/token")
	read := func() string {
		data, _ := os.ReadFile(path)
		return string(data)
	}
	writeCredential(t, path, []byte(`{"n":1}`))
	if _, err := g.syncAgentCredential(t.Context(), agent.Target, agent.Login, path, "local", false); err != nil {
		t.Fatal(err)
	}

	ctx, cancel := context.WithCancel(t.Context())
	renew = func() []byte {
		cancel() // the gateway stops while the server answers
		return []byte(`{"n":2}`)
	}
	if _, err := g.syncAgentCredential(ctx, agent.Target, agent.Login, path, "local", false); err != nil {
		t.Fatal(err)
	}
	if got := shared(); string(got.Data) != `{"n":2}` || read() != `{"n":2}` {
		t.Fatalf("renewal lost to a shutdown: row %s file %s", got.Data, read())
	}

	renew = func() []byte {
		// A directory in the file's place makes the install fail.
		if err := errors.Join(os.Remove(path), os.Mkdir(path, 0o700)); err != nil {
			t.Fatal(err)
		}
		return []byte(`{"n":3}`)
	}
	if _, err := g.syncAgentCredential(t.Context(), agent.Target, agent.Login, path, "local", false); err == nil {
		t.Fatal("the failed write was not reported")
	}
	if got := shared(); string(got.Data) != `{"n":3}` || got.Rev != 3 {
		t.Fatalf("renewal not published: %+v", got)
	}
	renew = nil
	if err := os.Remove(path); err != nil {
		t.Fatal(err)
	}
	writeCredential(t, path, []byte(`{"n":2}`)) // the spent file is still there
	if _, err := g.syncAgentCredential(t.Context(), agent.Target, agent.Login, path, "local", false); err != nil {
		t.Fatal(err)
	}
	if got := shared(); read() != `{"n":3}` || string(got.Data) != `{"n":3}` || got.Rev != 3 {
		t.Fatalf("spent file republished: row %s rev %d file %s", got.Data, got.Rev, read())
	}
}

// With a Main it alone renews, once it has claimed the row; without one the publisher does.
func TestAgentCredentialAnotherHolderRenewsWhenTheRenewerIsLate(t *testing.T) {
	g, _ := identityGateway(t, t.TempDir(), nil)
	self, err := g.store.NodeID(t.Context())
	if err != nil {
		t.Fatal(err)
	}
	overdue := time.Duration(-1) // how long the token has been due
	agent := registry.Entry{Harness: harness.Harness{Target: harness.Agy}, Login: &harness.LoginSpec{Refresh: func(_ context.Context, _ []byte, late time.Duration) ([]byte, error) {
		if overdue < late {
			return nil, nil
		}
		return []byte(`{"n":2}`), nil
	}}}
	path := filepath.Join(t.TempDir(), "token")
	writeCredential(t, path, []byte(`{"n":1}`))
	round := func() {
		t.Helper()
		if _, err := g.syncAgentCredential(t.Context(), agent.Target, agent.Login, path, self, false); err != nil {
			t.Fatal(err)
		}
	}
	round() // publishes
	shared, peerPublish := credentialRow(t, g, "agy/token")
	row := shared()
	row.Node = "birch" // the renewer is another machine
	peerPublish(row)
	overdue = 0
	if round(); shared().Rev != row.Rev {
		t.Fatal("a holder renewed on the renewer's turn")
	}
	overdue = renewalStep
	if round(); shared().Rev != row.Rev+1 || shared().Node != self || string(shared().Data) != `{"n":2}` {
		t.Fatalf("a holder did not take over from a late renewer: %+v", shared())
	}
}

func TestAgentCredentialOnlyMainRenewsWhileThereIsOne(t *testing.T) {
	g, _ := identityGateway(t, t.TempDir(), nil)
	self, err := g.store.NodeID(t.Context())
	if err != nil {
		t.Fatal(err)
	}
	renews := countedRenewal(t, g, self)
	shared, peerPublish := credentialRow(t, g, "agy/token")
	if renews() != 1 {
		t.Fatal("the publisher did not renew without a Main")
	}
	archiveRoles(t, g, "birch", "birch")
	if renews() != 0 || renews() != 0 || shared().Node != self {
		t.Fatal("a publisher renewed while another machine is Main")
	}

	// This machine becomes Main while the row still names a peer.
	archiveRoles(t, g, self, self)
	row := shared()
	row.Node = "birch"
	peerPublish(row)
	if renews() != 0 || shared().Node != self || shared().Rev != row.Rev {
		t.Fatalf("Main did not claim the peer's row first: %+v", shared())
	}
	if renews() != 1 {
		t.Fatal("Main did not renew the row it claimed")
	}

	if released, err := g.store.ReleaseMain(t.Context(), 0); err != nil || !released {
		t.Fatal(released, err)
	}
	if renews() != 0 {
		t.Fatal("a released Main renewed")
	}
	peerPublish(row)
	if renews() != 0 || shared().Node != "birch" {
		t.Fatal("a released Main claimed a row")
	}
}

func TestAgentCredentialBorrowingUsesRegisteredLocalRecipients(t *testing.T) {
	home := t.TempDir()
	t.Setenv("HOME", home)
	t.Setenv("USERPROFILE", home)
	t.Setenv("AGENTPACK_HOME", filepath.Join(home, "ap"))
	t.Setenv("XDG_DATA_HOME", filepath.Join(home, "data"))
	t.Setenv("PI_CODING_AGENT_DIR", filepath.Join(home, "omp"))
	t.Setenv("OMP_PROFILE", "")
	credentialPath := func(target harness.Target) string {
		t.Helper()
		entry, err := registry.ByTarget(target)
		if err != nil {
			t.Fatal(err)
		}
		return entry.Login.Credential()
	}
	source := credentialPath(harness.Codex)
	destination := credentialPath(harness.OpenCode)
	write := func(path, value string) {
		t.Helper()
		if err := os.MkdirAll(filepath.Dir(path), 0o700); err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(path, []byte(value), 0o600); err != nil {
			t.Fatal(err)
		}
	}
	g := new(Gateway)
	write(source, `{"OPENAI_API_KEY":"fixture-api-key"}`)
	g.borrowAgentCredentials(t.Context())
	if _, err := os.Stat(destination); !errors.Is(err, os.ErrNotExist) {
		t.Fatalf("API-key-only sign-in reached OpenCode: %v", err)
	}

	const access = "h.eyJleHAiOjQwNzA5MDg4MDB9.s"
	const sourceJSON = `{"tokens":{"access_token":"` + access + `","refresh_token":"fixture-refresh","account_id":"fixture-account"}}`
	write(source, sourceJSON)
	g.borrowAgentCredentials(t.Context())
	borrowed, err := os.ReadFile(destination)
	if err != nil {
		t.Fatal(err)
	}
	var providers map[string]map[string]any
	if err := json.Unmarshal(borrowed, &providers); err != nil {
		t.Fatal(err)
	}
	entry := providers["openai"]
	if len(providers) != 1 || len(entry) != 5 || entry["type"] != "oauth" || entry["access"] != access || entry["accountId"] != "fixture-account" || entry["refresh"] != "" || entry["expires"] != float64(4070908800000) {
		t.Fatal("registered recipient did not receive exactly the access grant")
	}
	if lender, err := os.ReadFile(source); err != nil || string(lender) != sourceJSON {
		t.Fatal("borrowing changed the lender's credential")
	}
}

type refusedTransport struct{ requests atomic.Int32 }

func (r *refusedTransport) RoundTrip(*http.Request) (*http.Response, error) {
	r.requests.Add(1)
	return nil, errors.New("tests never reach the network")
}

// A gateway in a temporary home leaves the sign-ins under the user's home alone: test gateways once
// spent a developer's real Codex refresh token and deleted ~/.codex/auth.json.
func TestTemporaryGatewayLeavesUserSignInsAlone(t *testing.T) {
	root := t.TempDir()
	temp, user := filepath.Join(root, "tmp"), filepath.Join(root, "user") // the decoy stands outside the temporary directory, like a real home
	for _, key := range []string{"TMPDIR", "TMP", "TEMP"} {
		t.Setenv(key, temp)
	}
	t.Setenv("HOME", user)
	t.Setenv("USERPROFILE", user)
	long := time.Now().Add(-30 * 24 * time.Hour) // both sign-ins are due for renewal
	decoys := map[string]string{
		".codex/auth.json":          fmt.Sprintf(`{"tokens":{"access_token":"decoy","refresh_token":"decoy-refresh"},"last_refresh":%q}`, long.Format(time.RFC3339)),
		".claude/.credentials.json": fmt.Sprintf(`{"claudeAiOauth":{"accessToken":"decoy","refreshToken":"decoy-refresh","expiresAt":%d}}`, long.UnixMilli()),
	}
	for name, data := range decoys {
		path := filepath.Join(user, filepath.FromSlash(name))
		if err := os.MkdirAll(filepath.Dir(path), 0o700); err != nil {
			t.Fatal(err)
		}
		writeCredential(t, path, []byte(data))
	}
	tree := func() map[string]string {
		files := map[string]string{}
		_ = filepath.WalkDir(user, func(path string, entry fs.DirEntry, err error) error {
			if err == nil && !entry.IsDir() {
				data, _ := os.ReadFile(path)
				files[path] = string(data)
			}
			return err
		})
		return files
	}
	before := tree()
	network := &refusedTransport{}
	saved := http.DefaultTransport
	http.DefaultTransport = network
	t.Cleanup(func() { http.DefaultTransport = saved })

	home := filepath.Join(temp, "gateway")
	if err := os.MkdirAll(home, 0o700); err != nil {
		t.Fatal(err)
	}
	g, _ := identityGateway(t, home, nil)
	done := make(chan struct{})
	go func() { g.runAgentCredentials(t.Context(), time.Hour); close(done) }()
	select {
	case <-done:
	case <-time.After(5 * time.Second): // reached only when the loop ran: it waits an hour for its next round
		t.Fatal("the credential loop ran in a temporary home")
	}
	if after := tree(); !maps.Equal(before, after) {
		t.Fatalf("user sign-ins changed:\nbefore %v\nafter  %v", before, after)
	}
	if n := network.requests.Load(); n != 0 {
		t.Fatalf("%d refresh requests", n)
	}
}
