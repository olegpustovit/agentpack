package acp

import (
	"context"
	"encoding/json"
	"testing"

	sdkacp "github.com/coder/acp-go-sdk"
)

// answering answers every permission request the client logs with option, and counts them.
func answering(client *HarnessClient, option string) *int {
	asked := new(int)
	client.Log.SetOnAppend(func(entry LogEntry) {
		var request struct {
			RequestID string `json:"requestId"`
		}
		if entry.Kind == "permission_request" && json.Unmarshal(entry.Payload, &request) == nil {
			*asked++
			client.Broker.Answer(request.RequestID, option)
		}
	})
	return asked
}

func TestAskCommandLogsTheRequestAndReturnsTheAnswer(t *testing.T) {
	for _, test := range []struct {
		answer string
		want   bool
	}{{"allow", true}, {"reject", false}} {
		client := NewHarnessClient("", nil, nil)
		asked := answering(client, test.answer)
		allowed, err := client.AskCommand(context.Background(), "sh-1", "make test")
		if err != nil || allowed != test.want || *asked != 1 {
			t.Fatalf("answer %q: allowed=%v err=%v asked=%d", test.answer, allowed, err, *asked)
		}
		entries, _, _ := client.Log.ReadSince(0)
		var request map[string]any
		if err := json.Unmarshal(entries[0].Payload, &request); err != nil || request["toolCallId"] != "sh-1" || request["tool"] != "execute" || request["summary"] != "make test" {
			t.Fatalf("permission_request = %s (%v)", entries[0].Payload, err)
		}
	}
}

// Bypass answers a command for another machine as it does one for the chat's own.
func TestAskCommandFollowsBypass(t *testing.T) {
	client := NewHarnessClient("", nil, nil)
	client.AutoApprove = func() bool { return true }
	asked := answering(client, "reject")
	for _, title := range []string{"make test", "kyiv-grid: make test"} {
		if allowed, err := client.AskCommand(context.Background(), "sh-"+title, title); err != nil || !allowed || *asked != 0 {
			t.Fatalf("%s: allowed=%v err=%v asked=%d", title, allowed, err, *asked)
		}
	}
}

func TestLogCellUpdateStampsTheCell(t *testing.T) {
	client := NewHarnessClient("", nil, nil)
	client.LogCellUpdate(sdkacp.StartToolCall("sh-1", "ls", sdkacp.WithStartKind(sdkacp.ToolKindExecute)), "cell-7")
	entries, _, _ := client.Log.ReadSince(0)
	var payload map[string]any
	if len(entries) != 1 || entries[0].Kind != "tool_call" || json.Unmarshal(entries[0].Payload, &payload) != nil ||
		payload["_cell"] != "cell-7" || payload["toolCallId"] != "sh-1" || payload["kind"] != "execute" {
		t.Fatalf("entries = %+v", entries)
	}
}

// The rows sh logs are ordinary execute tool calls: the reducer keeps one row, the update merged in.
func TestReducerShowsAShellCallAsOneExecuteRow(t *testing.T) {
	client := NewHarnessClient("", nil, nil)
	client.LogCellUpdate(sdkacp.StartToolCall("sh-1", "ls", sdkacp.WithStartKind(sdkacp.ToolKindExecute), sdkacp.WithStartRawInput(map[string]string{"command": "ls"})), "cell-7")
	client.LogCellUpdate(sdkacp.UpdateToolCall("sh-1", sdkacp.WithUpdateStatus(sdkacp.ToolCallStatusCompleted), sdkacp.WithUpdateRawOutput("a\n")), "cell-7")
	entries, _, _ := client.Log.ReadSince(0)
	reducer := ThreadReducer{keepItems: true}
	var state ThreadState
	for _, entry := range entries {
		state = reducer.Apply(entry)
	}
	var row map[string]any
	if len(state.Items) != 1 || state.Items[0].Kind != "tool" || json.Unmarshal(state.Items[0].Data, &row) != nil ||
		row["kind"] != "execute" || row["title"] != "ls" || row["status"] != "completed" || row["rawOutput"] != "a\n" || row["_cell"] != "cell-7" {
		t.Fatalf("items = %+v", state.Items)
	}
}
