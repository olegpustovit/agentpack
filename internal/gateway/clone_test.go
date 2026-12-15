package gateway

import (
	"errors"
	"os"
	"path/filepath"
	"testing"
	"time"

	"github.com/olegpustovit/agentpack/internal/native"
)

func TestCloneCutShortLeavesNoCheckout(t *testing.T) {
	source := gitRepo(t)
	t.Setenv("GIT_ALLOW_PROTOCOL", "file")
	home := t.TempDir()
	g, _ := identityGateway(t, home, nil)
	template := t.TempDir()
	hook := filepath.Join(template, "hooks", "post-checkout")
	if err := os.MkdirAll(filepath.Dir(hook), 0o755); err != nil {
		t.Fatal(err)
	}
	// Stands in for a long Git LFS checkout.
	if err := os.WriteFile(hook, []byte("#!/bin/sh\nexec sleep 5 >/dev/null 2>&1 </dev/null\n"), 0o755); err != nil {
		t.Fatal(err)
	}
	old := gitCloneTimeout
	gitCloneTimeout = 300 * time.Millisecond
	t.Cleanup(func() { gitCloneTimeout = old })

	if _, _, err := g.ensureProjectCheckout(t.Context(), source, "", "tool", native.GitHubToken{}, "", []string{"--template", template}); err == nil {
		t.Fatal("a clone past its deadline succeeded")
	}
	if _, err := os.Lstat(filepath.Join(projectsRoot(g.workspaceFolder(t.Context())), "tool")); !errors.Is(err, os.ErrNotExist) {
		t.Fatalf("partial clone left behind: %v", err)
	}
}
