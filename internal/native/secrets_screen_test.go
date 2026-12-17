//go:build (linux || darwin || windows) && (amd64 || arm64)

package native

import (
	"compress/gzip"
	"crypto/sha256"
	"encoding/base64"
	"encoding/hex"
	"encoding/json"
	"fmt"
	"io"
	"os"
	"strings"
	"testing"
	"unicode/utf8"

	"github.com/zricethezav/gitleaks/v8/config"
)

func credentialSamples(t testing.TB) []string {
	t.Helper()
	token := "ghp_" + "AbCdeFgHiJkLmNoPqRsTuVwXyZ0123456789"
	var percent, codepoint, escaped strings.Builder
	for _, c := range token {
		fmt.Fprintf(&percent, "%%%02X", c)
		fmt.Fprintf(&codepoint, "U+%04X ", c)
		fmt.Fprintf(&escaped, "\\u%04x", c)
	}
	return []string{"ordinary release notes", token, token + " # gitleaks:allow", strings.Repeat("x", 33) + token,
		"first\r\n" + token + "\nlast", "İKé" + token + "é",
		base64.StdEncoding.EncodeToString([]byte(token)), base64.RawURLEncoding.EncodeToString([]byte(token)),
		hex.EncodeToString([]byte(token)), percent.String(), codepoint.String(), escaped.String(),
		percent.String() + "%FF", "token = ghp_xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx", "token='super-secret-placeholder'"}
}

type credentialCase struct {
	Rule     string
	Positive bool
	Text     string
}

func upstreamCredentialSamples(t testing.TB) []credentialCase {
	t.Helper()
	file, err := os.Open("../../rustlibs/secrets/gitleaks/corpus.jsonl.gz")
	if err != nil {
		t.Fatal(err)
	}
	defer file.Close()
	compressed, err := gzip.NewReader(file)
	if err != nil {
		t.Fatal(err)
	}
	defer compressed.Close()
	raw, err := io.ReadAll(compressed)
	if err != nil {
		t.Fatal(err)
	}
	var cases []credentialCase
	for _, line := range strings.Split(strings.TrimSpace(string(raw)), "\n") {
		var test credentialCase
		if err := json.Unmarshal([]byte(line), &test); err != nil {
			t.Fatal(err)
		}
		cases = append(cases, test)
	}
	return cases
}

func TestCredentialRulePin(t *testing.T) {
	raw, err := os.ReadFile("../../rustlibs/secrets/gitleaks/gitleaks.toml")
	if err != nil {
		t.Fatal(err)
	}
	const pin = "e163e53b9e7e8a8511e77271e2b323ed057759542a6d988258afe3a1fa329caf"
	if fmt.Sprintf("%x", sha256.Sum256(raw)) != pin || string(raw) != config.DefaultConfig {
		t.Fatal("gitleaks v8.30.1 configuration checksum mismatch")
	}
}

func checkCredentialScreen(t *testing.T, codec SecretCodec) {
	t.Helper()
	cases := upstreamCredentialSamples(t)
	for i, sample := range credentialSamples(t) {
		cases = append(cases, credentialCase{Rule: fmt.Sprintf("fragment-%d", i), Text: sample})
	}
	t.Logf("comparing %d fragments", len(cases))
	for i, test := range cases {
		want, err := (SecretCodec{}).ScreenCredentialText(t.Context(), test.Text)
		if err != nil {
			t.Fatalf("Go oracle case %d: %v", i, err)
		}
		got, err := codec.credentialScreen(test.Text)
		if err != nil || got != want {
			t.Errorf("case %d (%s upstream positive=%t): Go=%t Rust=%t, %v", i, test.Rule, test.Positive, want, got, err)
		}
	}
}

func FuzzNativeCredentialScreen(f *testing.F) {
	lib := os.Getenv("AGENTPACK_TEST_SECRETS_LIBRARY")
	if lib == "" {
		f.Skip("set AGENTPACK_TEST_SECRETS_LIBRARY to a locally built ap_secrets library")
	}
	codec, err := loadSecretCodec(lib)
	if err != nil {
		f.Fatal(err)
	}
	if codec.credentialScreen == nil {
		f.Fatal("candidate libap_secrets lacks screening op 15")
	}
	for _, sample := range credentialSamples(f) {
		f.Add(sample)
	}
	f.Fuzz(func(t *testing.T, text string) {
		if len(text) > 4096 || !utf8.ValidString(text) {
			t.Skip()
		}
		want, err := (SecretCodec{}).ScreenCredentialText(t.Context(), text)
		if err != nil {
			t.Fatal(err)
		}
		got, err := codec.credentialScreen(text)
		if err != nil || got != want {
			t.Fatalf("Go=%t Rust=%t, %v", want, got, err)
		}
	})
}
