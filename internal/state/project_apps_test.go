package state

import (
	"testing"

	"github.com/olegpustovit/agentpack/internal/manifest"
)

func TestRekeyMergesBothKeysAppDefinitions(t *testing.T) {
	s, err := Open(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = s.Close() })
	ctx := t.Context()
	define := func(key string, apps ...string) {
		t.Helper()
		if err := s.EditProjectAppConfig(ctx, key, func(c *manifest.AppConfig) error {
			for _, name := range apps {
				c.Apps[name] = manifest.AppSpec{Run: "serve " + key}
			}
			return nil
		}); err != nil {
			t.Fatal(err)
		}
	}
	// The origin key's document is older; the local key's is written later and wins the clash.
	define("github.com/owner/repo", "api", "shared")
	define("local:repo", "web", "shared")
	clashes, err := s.RekeySessions(ctx, "local:repo", "github.com/owner/repo")
	if err != nil {
		t.Fatal(err)
	}
	config, err := s.ProjectAppConfig(ctx, "github.com/owner/repo")
	if err != nil {
		t.Fatal(err)
	}
	if len(config.Apps) != 3 || config.Apps["api"].Run != "serve github.com/owner/repo" || config.Apps["web"].Run != "serve local:repo" || config.Apps["shared"].Run != "serve local:repo" {
		t.Fatalf("merged apps = %+v", config.Apps)
	}
	if len(clashes) != 1 || clashes[0] != "app shared" {
		t.Fatalf("clashes = %v", clashes)
	}
	if old, err := s.ProjectAppConfig(ctx, "local:repo"); err != nil || len(old.Apps) != 0 {
		t.Fatalf("old key kept %+v, err=%v", old.Apps, err)
	}
}
