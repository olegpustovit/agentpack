package network

import (
	"encoding/json"
	"fmt"
	"strings"
	"testing"

	"github.com/olegpustovit/agentpack/internal/acp"
	"github.com/olegpustovit/agentpack/internal/state"
)

// BenchmarkStreamedReply stores the same coalesced message in 100 worker
// flushes, including the durable event and session-progress updates.
func BenchmarkStreamedReply(b *testing.B) {
	const flushes = 100
	store, err := state.Open(b.TempDir())
	if err != nil {
		b.Fatal(err)
	}
	defer store.Close()
	payloads := make([]json.RawMessage, flushes)
	for i := range payloads {
		payloads[i] = json.RawMessage(fmt.Sprintf(`{"text":{"text":%q}}`, strings.Repeat("x", 20*(i+1))))
	}
	for i := range b.N {
		b.StopTimer()
		id := fmt.Sprint(i)
		if _, err := store.DB.Exec("INSERT INTO sessions(id,node_id,transport) VALUES (?,"+state.LocalNodeSQL+",'acp')", id); err != nil {
			b.Fatal(err)
		}
		b.StartTimer()
		for _, raw := range payloads {
			changelog := acp.LogChanges{LastSeq: 1, Entries: []acp.LogEntry{{Seq: 1, Kind: "agent_message_chunk", Payload: raw}}}
			if err := PersistConversationChangesSince(b.Context(), store.DB, id, changelog, 0, false); err != nil {
				b.Fatal(err)
			}
		}
	}
	b.ReportMetric(flushes, "flushes/op")
}
