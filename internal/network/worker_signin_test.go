package network

import (
	"fmt"
	"os"
	"path/filepath"
	"runtime"
	"slices"
	"testing"
	"time"
)

// A claude run from a Codex shell must use the synced sign-in Claude chats use, not the default
// Keychain login, which lapses unrenewed; a Claude chat still picks its own.
func TestOtherAgentsShellsGetClaudesSyncedSignIn(t *testing.T) {
	if runtime.GOOS != "darwin" {
		t.Skip("Claude reads the Keychain first only on macOS")
	}
	home := t.TempDir()
	t.Setenv("HOME", home)
	os.Unsetenv("CLAUDE_CONFIG_DIR")
	os.Unsetenv("CLAUDE_SECURESTORAGE_CONFIG_DIR")
	if err := os.MkdirAll(filepath.Join(home, ".claude"), 0o700); err != nil {
		t.Fatal(err)
	}
	file := fmt.Sprintf(`{"claudeAiOauth":{"accessToken":"a","refreshToken":"r","expiresAt":%d}}`, time.Now().Add(time.Hour).UnixMilli())
	if err := os.WriteFile(filepath.Join(home, ".claude", ".credentials.json"), []byte(file), 0o600); err != nil {
		t.Fatal(err)
	}
	want := "CLAUDE_SECURESTORAGE_CONFIG_DIR=" + filepath.Join(home, ".claude") + "/."
	if got := otherSignIns("codex", nil); !slices.Contains(got, want) {
		t.Fatalf("codex shell env %q, want %q", got, want)
	}
	if got := otherSignIns("claude", nil); len(got) != 0 {
		t.Fatalf("claude chat got %q; its launch chooses its own sign-in", got)
	}
	if got := otherSignIns("codex", []string{"CLAUDE_SECURESTORAGE_CONFIG_DIR=/elsewhere"}); len(got) != 0 {
		t.Fatalf("overrode a set key: %q", got)
	}
}
