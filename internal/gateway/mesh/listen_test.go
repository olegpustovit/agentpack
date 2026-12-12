package mesh

import (
	"errors"
	"testing"

	"github.com/olegpustovit/agentpack/internal/obs"
)

// A gateway whose mesh port another process holds runs without a peer listener while that process
// answers peers for it; that is an issue to see, recorded once per change, not each retry.
func TestPeerListenerProblemIsRecordedOncePerChange(t *testing.T) {
	queue := obs.NewQueue()
	ctx := obs.WithSink(t.Context(), queue, obs.Metadata{Proc: "gateway"})
	var problem listenProblem
	busy := errors.New("listen tcp 100.91.171.110:7421: bind: address already in use")
	for _, err := range []error{busy, busy, nil, busy} {
		problem.report(ctx, err)
	}
	if n := len(queue.Events); n != 2 {
		t.Fatalf("recorded %d events, want 2", n)
	}
	if event := <-queue.Events; event.Kind != "gateway.tailnet_sharing" || event.Level != "error" {
		t.Fatalf("event %+v", event)
	}
}
