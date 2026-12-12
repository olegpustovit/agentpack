package network

import (
	"testing"

	sdkacp "github.com/coder/acp-go-sdk"
)

// Cursor answers a session/load for a session it dropped with invalid params, not ACP's
// resource-not-found; the chat must start a new session instead of failing every reload.
func TestCursorsUnknownSessionIsAMissingSession(t *testing.T) {
	for _, tt := range []struct {
		err  sdkacp.RequestError
		want bool
	}{
		{sdkacp.RequestError{Code: resourceNotFound, Message: "Resource not found"}, true},
		{sdkacp.RequestError{Code: -32602, Message: "Invalid params", Data: map[string]any{"message": "Session \"d92d622d\" not found"}}, true},
		{sdkacp.RequestError{Code: -32602, Message: "Invalid params", Data: map[string]any{"message": "cwd must be absolute"}}, false},
		{sdkacp.RequestError{Code: -32603, Message: "Internal error"}, false},
	} {
		if got := missingSession(&tt.err); got != tt.want {
			t.Errorf("%+v: %v", tt.err, got)
		}
	}
}
