package environment

import (
	"encoding/json"
	"os"
	"path/filepath"
	"strings"
	"testing"
)

func TestExportSupportCapsuleRedactsPaths(t *testing.T) {
	t.Parallel()
	receipt := Receipt{
		DiagnosticRefs: []string{"/private/diagnostics/SENTINEL-PRIVATE"}, SchemaVersion: 1, ReceiptID: "r1", SourceIdentity: "sha256-source-v1:" + strings.Repeat("a", 64),
		LockDigest: "sha256:" + strings.Repeat("b", 64),
		Target:     ReceiptTarget{Adapter: "claude", NativeVersion: "2.1.295"},
		Findings: []Finding{{
			Code: "CONFIG_SHADOWED", Message: "see /home/secret/user/.claude/skills/helper",
			Source: "/home/secret/user/.claude/skills/helper",
		}},
		Properties: []ObservedProperty{{
			ArtifactID: "/tmp/private/skills/review", Property: "source_digest",
			EvidenceDigest: "sha256:SENTINEL-DIAGNOSTIC-DIGEST", Value: "sha256:should-not-leak", Evidence: EvidenceUnknown,
		}},
	}
	capsule := ExportSupportCapsule(receipt)
	if capsule.SourceID != "sha256-source-v1:"+strings.Repeat("a", 16)+"…" {
		t.Fatalf("source identity prefix lost: %q", capsule.SourceID)
	}
	path := filepath.Join(t.TempDir(), "capsule.json")
	if err := WriteSupportCapsule(path, capsule); err != nil {
		t.Fatal(err)
	}
	data, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	text := string(data)
	for _, leak := range []string{"SENTINEL-PRIVATE", "SENTINEL-DIAGNOSTIC-DIGEST", "/home/secret", "should-not-leak", strings.Repeat("a", 40)} {
		if strings.Contains(text, leak) {
			t.Fatalf("capsule leaked %q in %s", leak, text)
		}
	}
	if !strings.Contains(text, `<private>`) && !strings.Contains(text, `\u003cprivate\u003e`) {
		t.Fatalf("expected redacted path, got %s", text)
	}
}

func TestSupportCapsuleOmitsArbitraryNativeSecrets(t *testing.T) {
	receipt := Receipt{ReceiptID: "private-receipt", Mode: "private-team", Target: ReceiptTarget{Adapter: "codex", NativeVersion: "codex-cli 0.159.3"}, Findings: []Finding{{Code: "NATIVE_PROBE_FAILED", Message: "failed: bearer sentinel-secret at /Users/private/work", Remedy: "token=sentinel-secret", Source: "/Users/private/work", Winner: "private-skill"}}, Properties: []ObservedProperty{{ArtifactID: "private-skill", Property: "secret_property", Value: map[string]any{"token": "sentinel-secret"}, Reason: "sentinel-secret", EvidenceRef: "/Users/private/evidence"}}}
	data, err := json.Marshal(ExportSupportCapsule(receipt))
	if err != nil {
		t.Fatal(err)
	}
	for _, secret := range []string{"sentinel-secret", "/Users/private", "private-skill", "private-team", "private-receipt"} {
		if strings.Contains(string(data), secret) {
			t.Fatalf("capsule leaked %s: %s", secret, data)
		}
	}
	if !strings.Contains(string(data), "0.159.3") {
		t.Fatal("public version omitted")
	}
}
