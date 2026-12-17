package integration

import (
	"github.com/olegpustovit/agentpack/internal/cli"
	"github.com/olegpustovit/agentpack/internal/state"
	"os"
	"os/exec"
	"strings"
	"testing"
)

func TestRustMainGoParity(t *testing.T) {
	library := os.Getenv("AGENTPACK_RUST_DB")
	if library == "" {
		t.Skip("requires pinned DB")
	}
	binary := installBrowserParity(t, t.TempDir(), rustHost(t), library)
	t.Setenv("AGENTPACK_IMPL_DB", "go")
	for _, rust := range []bool{false, true} {
		home := t.TempDir()
		t.Setenv("AGENTPACK_HOME", home)
		store, err := state.Open(home)
		if err != nil {
			t.Fatal(err)
		}
		defer store.Close()
		if err = store.BindNode(t.Context(), "new-main"); err != nil {
			t.Fatal(err)
		}
		run := func(input string, success bool, want string, args ...string) {
			t.Helper()
			args = append([]string{"gateway", "main"}, args...)
			var out, stderr strings.Builder
			if rust {
				cmd := exec.CommandContext(t.Context(), binary, args...)
				cmd.Stdin = strings.NewReader(input)
				cmd.Stdout = &out
				cmd.Stderr = &stderr
				err = cmd.Run()
			} else {
				runner := cli.Runner{Stdin: strings.NewReader(input), Stdout: &out, Stderr: &stderr}
				_, err = runner.Execute(t.Context(), args)
			}
			if (err == nil) != success || strings.TrimSpace(out.String()) != want {
				t.Fatalf("rust=%t %v: got %q %v %s", rust, args, out.String(), err, stderr.String())
			}
		}
		run("", true, "none · archive not ready")
		run("", true, "This machine is the main gateway.", "set")
		run("", true, "This machine is the main gateway.", "set")
		if _, err = store.DB.Exec("UPDATE mesh_settings SET value='old-main' WHERE key IN ('main_node','archive_node')"); err != nil {
			t.Fatal(err)
		}
		run("cancel\n", false, "", "set")
		run("", true, "old-main · archive ready")
		run("switch\n", true, "This machine is the main gateway.", "set")
		roles, err := store.Main(t.Context())
		if err != nil || roles.MainNode != "new-main" || roles.ArchiveNode != "old-main" || roles.Epoch != 2 {
			t.Fatalf("rust=%t roles=%+v %v", rust, roles, err)
		}
		run("", false, "", "archive-ready")
		run("", true, "Archive ready on the main gateway.", "archive-ready", "--empty")
		run("", true, "Archive ready on the main gateway.", "archive-ready")
		if _, err = store.DB.Exec("INSERT INTO sessions(id,archived_at,archived_seq) VALUES ('missing',1,2)"); err != nil {
			t.Fatal(err)
		}
		run("", false, "", "archive-ready")
		run("", false, "", "archive-ready", "--empty")
	}
}
