package native

import (
	"errors"
	"slices"
	"testing"
)

func TestGoMCPProcessEnvironment(t *testing.T) {
	checkMCPProcessEnvironment(t, SecretCodec{})
}

func checkMCPProcessEnvironment(t *testing.T, codec SecretCodec) {
	t.Helper()
	for _, fixture := range []struct{ name, value string }{
		{"FIXTURE", "a=b\x00\xff"}, {"EMPTY", ""}, {"", ""}, {"UNICODE", "twig/🌱"},
	} {
		env := NewMCPEnvironment(map[string]string{fixture.name: fixture.value})
		got, err := codec.appendMCPEnvironment([]string{"BASE=before"}, env, nil)
		if err != nil || !slices.Equal(got, []string{"BASE=before", fixture.name + "=" + fixture.value}) {
			t.Fatalf("MCP process environment parity failed: %v", err)
		}
	}
}

func TestMCPProcessEnvironmentFailsClosed(t *testing.T) {
	failure := errors.New("synthetic encoding failure")
	codec := SecretCodec{mcpEnvironment: func(_, _ string) (string, error) { return "", failure }}
	var redactor MCPRedactor
	got, err := codec.appendMCPEnvironment(nil, NewMCPEnvironment(map[string]string{"FIXTURE": "fixture-value"}), &redactor)
	if got != nil || !errors.Is(err, failure) || redactor.ContainsSent([]byte("fixture-value")) {
		t.Fatal("failed encoding published process entries or redaction state")
	}
}
