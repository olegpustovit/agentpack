package network

import (
	"context"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"strings"
	"sync/atomic"
	"testing"
	"time"

	"github.com/olegpustovit/agentpack/internal/acp"
)

func TestCrewAttemptCancellationFencesTransition(t *testing.T) {
	a, b, late := CrewAttemptID("turn", 1), CrewAttemptID("turn", 2), CrewAttemptID("turn", 3)
	started := make(chan string, 3)
	aDone, aReturning, cancelStarted, sendCancel := make(chan struct{}), make(chan struct{}), make(chan struct{}), make(chan struct{})
	var calls atomic.Int32
	broker := acp.NewBroker(func(ctx context.Context, in acp.PromptInput) error {
		started <- in.QueueID
		if in.QueueID == a {
			select {
			case <-aDone:
			case <-t.Context().Done():
			}
			close(aReturning)
		} else {
			<-t.Context().Done()
		}
		return nil
	}, func(ctx context.Context) error {
		if calls.Add(1) == 1 {
			close(cancelStarted)
		}
		select {
		case <-sendCancel:
			return nil
		case <-t.Context().Done():
			return t.Context().Err()
		}
	}, nil, nil)
	cs := NewConversationSession(acp.NewEventLog(0), broker)
	cs.queuesPrompts = true
	secret := strings.Repeat("a", 32)
	worker, err := WorkerHandler(t.Context(), nil, cs, secret, "")
	if err != nil {
		t.Fatal(err)
	}
	cancelAttempt := func(id, auth string) int {
		r := httptest.NewRequestWithContext(t.Context(), http.MethodDelete, "/conversation/crew-attempts/"+id, nil)
		r.Header.Set("Authorization", auth)
		w := httptest.NewRecorder()
		worker.handler.ServeHTTP(w, r)
		return w.Code
	}
	submit := func(id string) {
		t.Helper()
		if _, _, err := cs.Submit(t.Context(), acp.PromptInput{Text: "synthetic prompt", QueueID: id}, false); err != nil {
			t.Fatal(err)
		}
	}
	waitStart := func(id string) {
		t.Helper()
		select {
		case got := <-started:
			if got != id {
				t.Fatalf("started %q, want %q", got, id)
			}
		case <-time.After(time.Second):
			t.Fatal("prompt did not start")
		}
	}
	submit(a)
	waitStart(a)
	if proof := cs.crewDeliveryProof(secret, "fixture-token"); proof != signCrewDelivery(secret, "fixture-token", a) {
		t.Fatal("first delivering prompt did not attest")
	}
	if got := cancelAttempt(a, ""); got != http.StatusUnauthorized || calls.Load() != 0 {
		t.Fatalf("unauthenticated cancel returned %d with %d broker calls", got, calls.Load())
	}
	auth := "Bearer " + secret
	submit(b)
	if err := cs.SteerQueued(t.Context(), b); err == nil {
		t.Fatal("Crew attempt bypassed the turn runner by steering")
	}
	cs.deliverDuringTurn(true)
	if !cs.isQueued(b) {
		t.Fatal("Crew attempt bypassed the turn runner during delivery")
	}
	result := make(chan int, 1)
	go func() { result <- cancelAttempt(a, auth) }()
	select {
	case <-cancelStarted:
	case <-time.After(time.Second):
		t.Fatal("cancel did not enter broker")
	}
	if proof := cs.crewDeliveryProof(secret, "fixture-token"); proof != "" {
		t.Fatal("stopping attempt still attests while the broker drains")
	}
	close(aDone)
	select {
	case <-aReturning:
	case <-time.After(time.Second):
		t.Fatal("first prompt did not begin returning")
	}
	if cs.queueMu.TryLock() {
		cs.queueMu.Unlock()
		t.Fatal("turn transition was unlocked while cancellation was being sent")
	}
	close(sendCancel)
	select {
	case got := <-result:
		if got != http.StatusAccepted {
			t.Fatalf("active cancel returned %d", got)
		}
	case <-time.After(time.Second):
		t.Fatal("cancel did not return")
	}
	waitStart(b)
	var ends []string
	for _, entry := range cs.Log.Snapshot() {
		if entry.Kind != "crew_attempt_end" {
			continue
		}
		var end struct {
			QueueID string `json:"queueId"`
			After   int64  `json:"after"`
		}
		if err := json.Unmarshal(entry.Payload, &end); err != nil || end.After >= entry.Seq {
			t.Fatalf("bad terminal marker: %v", err)
		}
		ends = append(ends, end.QueueID)
	}
	if len(ends) != 1 || ends[0] != a {
		t.Fatal("turn runner did not record the exact drained attempt before starting its successor")
	}
	if got := cancelAttempt(a, auth); got != http.StatusNoContent || calls.Load() != 1 {
		t.Fatalf("stale cancel returned %d with %d broker calls", got, calls.Load())
	}
	if proof := cs.crewDeliveryProof(secret, "fixture-token"); proof != signCrewDelivery(secret, "fixture-token", b) {
		t.Fatal("stale cancel revoked the successor's delivery proof")
	}
	if got := cancelAttempt(late, auth); got != http.StatusNoContent {
		t.Fatalf("late-submission fence returned %d", got)
	}
	submit(late)
	if cs.isQueued(late) {
		t.Fatal("late submission requeued the canceled attempt")
	}
}
