package native

import (
	"encoding/json"
	"errors"
	"strings"
	"testing"
)

func TestGoMCPVaultScreen(t *testing.T) {
	checkMCPVaultScreen(t, SecretCodec{})
}

func checkMCPVaultScreen(t *testing.T, codec SecretCodec) {
	t.Helper()
	const escaped = "fixture <abc>\n\"🦀"
	var redactor MCPRedactor
	redactor.TrackHeaders(NewMCPBridgeHeaders(map[string]string{"Authorization": "Bearer fixture-first"}))
	redactor.TrackHeaders(NewMCPBridgeHeaders(map[string]string{"Authorization": "Bearer fixture-second"}))
	redactor.trackSent(escaped)
	encoded, err := json.Marshal(escaped)
	if err != nil {
		t.Fatal(err)
	}
	for _, tc := range []struct {
		data string
		want bool
	}{
		{"public fixture", false},
		{"fixture-first stopped working", true},
		{"Auth: Bearer fixture-second", true},
		{string(encoded), true},
		{escaped, false},
		{"\xfffixture-second", true},
		{"\xffpublic fixture", false},
	} {
		if got := codec.containsMCPSent([]byte(tc.data), redactor.sent); got != tc.want {
			t.Errorf("screen synthetic output %q = %t, want %t", tc.data, got, tc.want)
		}
	}
}

func TestMCPVaultScreenFailureAndFallback(t *testing.T) {
	var calls int
	codec := SecretCodec{mcpVaultScreen: func([]byte, [][]byte) (bool, error) {
		calls++
		return false, errors.New("fixture operation failed")
	}}
	sent := [][]byte{[]byte("fixture-vault")}
	if !codec.containsMCPSent([]byte("ordinary detail"), sent) || calls != 1 {
		t.Fatal("an advertised operation failure must suppress output")
	}
	if !codec.containsMCPSent([]byte("\xfffixture-vault"), sent) || codec.containsMCPSent([]byte("\xffpublic"), sent) || calls != 1 {
		t.Fatal("non-UTF-8 input must keep Go screening")
	}
	patterns := make([][]byte, mcpVaultScreenMaxPatterns+1)
	for i := range patterns {
		patterns[i] = sent[0]
	}
	if !codec.containsMCPSent([]byte("fixture-vault"), patterns) || calls != 1 {
		t.Fatal("too many tracked values must keep Go screening")
	}
	data := []byte(strings.Repeat("a", mcpVaultScreenMaxWork/mcpVaultScreenMaxPatterns) + " fixture-vault")
	if !codec.containsMCPSent(data, patterns[:mcpVaultScreenMaxPatterns]) || calls != 1 {
		t.Fatal("inputs exceeding the native scan budget must keep Go screening")
	}
	large := [][]byte{make([]byte, mcpVaultScreenMaxPatternBytes+1), sent[0]}
	if !codec.containsMCPSent([]byte("fixture-vault"), large) || calls != 1 {
		t.Fatal("oversized tracked values must keep Go screening")
	}
}
