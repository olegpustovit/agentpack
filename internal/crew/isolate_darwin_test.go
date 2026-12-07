package crew

import (
	"os"
	"os/exec"
	"path/filepath"
	"slices"
	"strings"
	"testing"
)

func TestCrewSeatbeltProfile(t *testing.T) {
	workspace := "/crew/work with \"quotes\""
	args := sandboxArgs(workspace, "/crew/home", "7480", "/cache/modules", []string{"/runtime/node", "/approved/claude"})
	for _, arg := range []string{"WORKSPACE=" + workspace, "HOME=/crew/home", "MCP=localhost:7480", "MODULES=/cache/modules", "NODE=/runtime/node", "CLAUDE=/approved/claude"} {
		if !slices.Contains(args, arg) {
			t.Fatalf("missing profile parameter %q", arg)
		}
	}
	profile := args[1]
	for _, rule := range []string{
		`(deny default)`,
		`(allow file-read* file-write* (subpath (param "HOME")) (subpath (param "WORKSPACE")))`,
		`(subpath (param "MODULES"))`,
		`(allow network-outbound (remote ip "*:443") (remote ip (param "MCP")))`,
	} {
		if !strings.Contains(profile, rule) {
			t.Fatalf("missing %s", rule)
		}
	}
	if strings.Contains(profile, workspace) || strings.Contains(profile, `(subpath "/Users")`) {
		t.Fatal("profile interpolated a user path or opened all home directories")
	}
}

func TestCrewSeatbeltConfinement(t *testing.T) {
	sandbox, err := Sandbox()
	if err != nil {
		t.Skip(err)
	}
	root, err := filepath.EvalSymlinks(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	workspace, home, modules := filepath.Join(root, "work"), filepath.Join(root, "home"), filepath.Join(root, "modules")
	for _, path := range []string{workspace, home, modules} {
		if err := os.Mkdir(path, 0700); err != nil {
			t.Fatal(err)
		}
	}
	canary := filepath.Join(root, "secret")
	if err := os.WriteFile(canary, []byte("host only\n"), 0600); err != nil {
		t.Fatal(err)
	}
	cmd := exec.Command("/bin/sh", "-c", `
  if (read -r line < "$CANARY"); then exit 1; fi
  if (: > "$MODULES/write"); then exit 2; fi
  : > "$HOME/write" && : > "$PWD/write"
 `)
	cmd.Env = []string{"HOME=" + home, "PWD=" + workspace, "CANARY=" + canary, "MODULES=" + modules}
	cmd.Dir = workspace
	release, err := Isolate(sandbox, cmd, workspace, home, "7480", modules, "/bin/sh")
	if err != nil {
		t.Fatal(err)
	}
	defer func() {
		if err := release(); err != nil {
			t.Error(err)
		}
	}()
	if output, err := cmd.CombinedOutput(); err != nil {
		t.Fatalf("sandbox check: %v\n%s", err, output)
	}
}
