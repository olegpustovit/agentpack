package gateway

import (
	"context"
	"crypto/rand"
	"encoding/json"
	"errors"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"reflect"
	"strings"
	"testing"
	"time"

	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/session"
	"github.com/olegpustovit/agentpack/internal/state"
	"github.com/olegpustovit/agentpack/internal/state/statetest"
)

func remember(home string, info session.SessionInfo) error {
	info.Directory = filepath.Clean(info.Directory)
	var err error
	info.FolderID, err = network.FolderIdentity(info.Directory)
	if err != nil {
		return err
	}
	info.ID, info.LastUsed = "session-"+rand.Text(), time.Now().UTC()
	store, err := state.Open(home)
	if err != nil {
		return err
	}
	defer store.Close()
	if err := session.UpsertSession(context.Background(), store.DB, info); err != nil {
		return err
	}
	return session.EndSession(context.Background(), store.DB, info.ID, info.State)
}

func TestOpenWorkerFollowsStableNodeBinding(t *testing.T) {
	home, directory := t.TempDir(), t.TempDir()
	worker, gateway := statetest.Open(t, home), statetest.Open(t, home)
	owner := session.Actor{Kind: "browser", User: testBrowserEmail, Node: "host"}
	info := session.SessionInfo{ID: "session-live", Directory: directory, Harness: "codex", Transport: "acp", StartedBy: &owner}
	if err := session.UpsertSession(t.Context(), worker.DB, info); err != nil {
		t.Fatal(err)
	}
	if err := gateway.BindNode(t.Context(), "stable-node"); err != nil {
		t.Fatal(err)
	}
	info.AgentSessionID = "native"
	if err := network.RememberACPConversationOwner(t.Context(), worker, info, ""); err != nil {
		t.Fatal("already-open worker lost its native claim", err)
	}
	if err := network.PatchWorkerConversationState(t.Context(), worker.DB, info.ID, "working"); err != nil {
		t.Fatal(err)
	}
	if err := session.UpsertSession(t.Context(), worker.DB, info); err != nil {
		t.Fatal(err)
	}
	if err := session.EndSession(t.Context(), worker.DB, info.ID, session.TerminalState{}); err != nil {
		t.Fatal(err)
	}
	var wrong int
	if err := gateway.Reader.QueryRow("SELECT count(*) FROM sessions WHERE node_id<>'stable-node'").Scan(&wrong); err != nil || wrong != 0 {
		t.Fatalf("worker wrote under stale identity: %d %v", wrong, err)
	}
	if got, err := session.StoredSession(t.Context(), gateway.Reader, info.ID); err != nil || got.AgentSessionID != "native" {
		t.Fatalf("bound session unavailable: %+v %v", got, err)
	}
}

func TestWorkerEndpointRequiresCanonicalSessionMetadata(t *testing.T) {
	home := t.TempDir()
	store := statetest.Open(t, home)
	g := &Gateway{store: store, auth: &gatewayAuth{store: store}, options: GatewayOptions{Home: home}}
	id := "session-test"
	directory := filepath.Join(home, "network", "sessions", id)
	if err := os.MkdirAll(directory, 0700); err != nil {
		t.Fatal(err)
	}
	data, err := json.Marshal(network.WorkerRecord{ID: id, Address: "127.0.0.1:1234", Secret: strings.Repeat("s", 64)})
	if err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(directory, "worker.json"), data, 0600); err != nil {
		t.Fatal(err)
	}
	if _, err := g.workerRecord(t.Context(), id); !errors.Is(err, session.ErrSessionNotFound) {
		t.Fatalf("endpoint without metadata accepted: %v", err)
	}
	r := httptest.NewRequest(http.MethodPost, "/api/sessions/"+id+"/stop", nil)
	w := httptest.NewRecorder()
	if g.authorizeACPWriteByID(w, r, id) || w.Code != http.StatusNotFound {
		t.Fatalf("missing metadata allowed a write: status=%d", w.Code)
	}
	owner := session.BrowserActor(testBrowserEmail)
	info := session.SessionInfo{ID: id, Name: "Durable label", Transport: "acp", AgentSessionID: "native", StartedBy: &owner}
	info.NodeID, err = store.NodeID(t.Context())
	if err != nil {
		t.Fatal(err)
	}
	if err := session.UpsertSession(t.Context(), store.DB, info); err != nil {
		t.Fatal(err)
	}
	record, err := g.workerRecord(t.Context(), id)
	if err != nil || !reflect.DeepEqual(record.Session, info) {
		t.Fatalf("gateway did not use canonical metadata: %+v %v", record.Session, err)
	}
}

func TestStoppingAStoppedWorkerSucceeds(t *testing.T) {
	if err := network.StopWorker(t.Context(), t.TempDir(), "session-test"); err != nil {
		t.Fatalf("a worker without an endpoint is already stopped: %v", err)
	}
}
