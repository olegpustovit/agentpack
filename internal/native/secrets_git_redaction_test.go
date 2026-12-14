package native

import (
	"encoding/base64"
	"errors"
	"strings"
	"testing"
)

func TestGoGitHubRedaction(t *testing.T) {
	checkGitHubRedaction(t, SecretCodec{})
}

func checkGitHubRedaction(t *testing.T, codec SecretCodec) {
	t.Helper()
	for _, token := range []string{"", "C", "xy", "abc", "aaaa", "fixture/🦀", "\xff\x00\xee", "[redacted]"} {
		basic := base64.StdEncoding.EncodeToString([]byte("x-access-token:" + token))
		for _, text := range []string{"", "unknown provider response", "\xff" + token + token + "\x00 Basic " + basic + " twice: " + basic} {
			want := text
			if token != "" {
				want = strings.ReplaceAll(strings.ReplaceAll(text, token, "[redacted]"), basic, "[redacted]")
			}
			if got := codec.redactGitHubDiagnostic(text, token); got != want {
				t.Fatalf("redaction mismatch for fixture %q: got %q, want %q", token, got, want)
			}
		}
	}
}

func TestGitHubRedactionDiscardsFailedNativeResult(t *testing.T) {
	codec := SecretCodec{githubRedaction: func(text, token string) (string, error) {
		return text, errors.New("synthetic redaction failure")
	}}
	if got := codec.redactGitHubDiagnostic("error with a fixture-token", "fixture-token"); got != "[redacted]" {
		t.Fatal("failed native operation did not discard the diagnostic")
	}
}
