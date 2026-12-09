package obs

import (
	"context"
	"testing"
)

func TestUntracedEventsStartTheirOwnTraces(t *testing.T) {
	ctx, parent := Start(ProcessTrace(context.Background()), "cli", "serve")
	_, a := Start(Untraced(ctx), "loop", "a")
	_, b := Start(Untraced(ctx), "loop", "b")
	if a.TraceID == parent.TraceID || b.TraceID == parent.TraceID || a.TraceID == b.TraceID || TraceParent(Untraced(ctx)) != "" {
		t.Fatalf("traces parent=%s a=%s b=%s", parent.TraceID, a.TraceID, b.TraceID)
	}
}
