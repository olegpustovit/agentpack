package integration

import (
	"io"
	"net/http"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"strings"
	"testing"
	"time"

	"github.com/olegpustovit/agentpack/internal/cache/indexdb"
	"github.com/olegpustovit/agentpack/internal/network"
)

func TestRustGitHubCheckoutGoParity(t *testing.T) {
	host := rustHost(t)
	library := os.Getenv("AGENTPACK_RUST_DB")
	if library == "" || runtime.GOOS == "windows" {
		t.Skip("requires pinned DB and a POSIX SSH fixture")
	}
	if _, err := exec.LookPath("git"); err != nil {
		t.Skip("git is required")
	}
	check := func(err error) {
		t.Helper()
		if err != nil {
			t.Fatal(err)
		}
	}
	root, err := filepath.EvalSymlinks(t.TempDir())
	check(err)
	bin := filepath.Join(root, "bin")
	check(os.Mkdir(bin, 0700))
	script := "#!/bin/sh\n[ \"$1\" = -G ] && [ \"$2\" = -- ] && [ \"$3\" = fixture-ssh ] || exit 1\nprintf 'hostname github.com\\n'\n"
	check(os.WriteFile(filepath.Join(bin, "ssh"), []byte(script), 0700))
	t.Setenv("PATH", bin+string(os.PathListSeparator)+os.Getenv("PATH"))
	user := filepath.Join(root, "user")
	t.Setenv("HOME", user)
	t.Setenv("USERPROFILE", user)
	t.Setenv("AGENTPACK_IMPL_DB", "go")
	t.Setenv("AGENTPACK_PUBLIC_URL", "")
	goHome, rustHome := filepath.Join(root, "go"), filepath.Join(root, "rust")
	t.Setenv("AGENTPACK_HOME", goHome)
	seedLifecycleState(t, goHome, "fixture-checkout-node")
	checkout := filepath.Join(user, "projects", "existing")
	check(os.MkdirAll(checkout, 0700))
	for _, args := range [][]string{{"init", "-q"}, {"remote", "add", "origin", "git@fixture-ssh:prior-owner/prior-repo.git"}} {
		if output, err := exec.Command("git", append([]string{"-C", checkout}, args...)...).CombinedOutput(); err != nil {
			t.Fatalf("git %v: %v %s", args, err, output)
		}
	}
	index, err := indexdb.Open(false)
	check(err)
	_, err = index.Exec("INSERT INTO github_metadata(bucket,key,body) VALUES(?,?,?)", []byte("github_repo_name"), []byte("prior-owner\x00prior-repo"), []byte(`{"name":"new-owner/new-repo","checked_at_unix":2000000000}`))
	check(err)
	check(index.Close())
	goRecord, rustRecord := startCrewThreadParity(t, root, goHome, rustHome, host, library)
	check(os.MkdirAll(filepath.Join(rustHome, "cache"), 0700))
	copyParityFile(t, filepath.Join(goHome, "cache", "index.db"), filepath.Join(rustHome, "cache", "index.db"), 0600)

	client := &http.Client{Timeout: 4 * time.Second, Transport: &http.Transport{}}
	t.Cleanup(client.CloseIdleConnections)
	var observations []map[string]any
	for _, record := range []network.NodeRecord{goRecord, rustRecord} {
		for _, query := range []string{"owner=new-owner&name=new-repo", "owner=prior-owner&name=prior-repo"} {
			origin := "http://" + record.Address
			request, err := http.NewRequestWithContext(t.Context(), http.MethodGet, origin+"/api/github/checkout?"+query, nil)
			check(err)
			request.Header.Set("Origin", origin)
			request.AddCookie(&http.Cookie{Name: "agentpack_session", Value: "owner"})
			response, err := client.Do(request)
			check(err)
			body, err := io.ReadAll(response.Body)
			response.Body.Close()
			check(err)
			if want := "{\"path\":\"" + checkout + "\",\"reuse\":true}\n"; response.StatusCode != 200 || string(body) != want {
				t.Fatalf("%s %s: %d %s, want %s", record.Address, query, response.StatusCode, body, want)
			}
			if record == goRecord {
				observations = append(observations, map[string]any{"query": query, "status": response.StatusCode, "body": strings.ReplaceAll(string(body), checkout, "$CHECKOUT")})
			}
		}
	}
	recordGoParity(t, "checkout.json", observations)
	recordGoParity(t, "ssh.json", []string{script})
}
