package integration

import (
	"context"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"io"
	"net/url"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/ncruces/go-sqlite3/driver"
	"github.com/olegpustovit/agentpack/internal/gateway"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/state"
)

func TestRustFreshBootstrapGoParity(t *testing.T) {
	host := rustHost(t)
	library := os.Getenv("AGENTPACK_RUST_DB")
	if library == "" {
		t.Skip("set AGENTPACK_RUST_DB to the real DB dylib")
	}
	t.Setenv("AGENTPACK_IMPL_DB", "go")
	root := t.TempDir()
	t.Setenv("XDG_CONFIG_HOME", filepath.Join(root, "config"))
	binary := installBrowserParity(t, root, host, library)
	command := func(ctx context.Context, home string, args ...string) *exec.Cmd {
		cmd := exec.CommandContext(ctx, binary, args...)
		cmd.Env = append(os.Environ(), "AGENTPACK_HOME="+home)
		return cmd
	}
	run := func(home string, args ...string) ([]byte, error) {
		ctx, cancel := context.WithTimeout(t.Context(), 15*time.Second)
		defer cancel()
		return command(ctx, home, args...).CombinedOutput()
	}
	probe := filepath.Join(root, "probe")
	if output, err := run(probe, "state", "init"); err != nil {
		if os.Getenv("AGENTPACK_REQUIRE_DB_BOOTSTRAP") != "1" && strings.Contains(string(output), "fresh bootstrap capability") {
			if _, err := os.Stat(probe); !os.IsNotExist(err) {
				t.Fatalf("old DB pin touched the fresh home: %v", err)
			}
			t.Skip("pinned DB does not advertise fresh bootstrap")
		}
		t.Fatalf("fresh state init: %v %s", err, output)
	}
	redirected := filepath.Join(root, "redirected-home")
	target := filepath.Join(root, "redirect-target")
	if err := os.Mkdir(target, 0700); err != nil {
		t.Fatal(err)
	}
	redirectError := redirectBootstrapHome(t, redirected, target)
	if out, err := run(redirected, "state", "init"); err == nil || !strings.Contains(string(out), redirectError) {
		t.Fatalf("initialization followed a redirected home: %v %s", err, out)
	}
	if _, err := os.Stat(filepath.Join(target, "state.db")); !os.IsNotExist(err) {
		t.Fatalf("refusal touched the redirect target database: %v", err)
	}

	home := filepath.Join(root, "并发 home")
	if err := os.Mkdir(home, 0755); err != nil {
		t.Fatal(err)
	}
	start := make(chan struct{})
	var concurrent sync.WaitGroup
	for range 8 {
		concurrent.Go(func() {
			<-start
			if out, err := run(home, "state", "init"); err != nil {
				t.Errorf("concurrent state init: %v %s", err, out)
			}
		})
	}
	close(start)
	concurrent.Wait()
	if t.Failed() {
		return
	}
	checkPrivateBootstrapPath(t, home, true)
	checkPrivateBootstrapPath(t, filepath.Join(home, "state.db"), false)
	inspect, err := run(home, "state", "inspect")
	if err != nil {
		t.Fatalf("inspect initialized state: %v %s", err, inspect)
	}
	if out, err := run(home, "state", "init"); err != nil {
		t.Fatalf("reopen initialized state: %v %s", err, out)
	}
	if reopened, err := run(home, "state", "inspect"); err != nil || string(reopened) != string(inspect) {
		t.Fatalf("reopen changed initialized state: %s to %s (%v)", inspect, reopened, err)
	}

	freshGateway := filepath.Join(root, "first gateway")
	serving := command(t.Context(), freshGateway, "gateway", "serve", "--listen", "127.0.0.1:0")
	serving.Stdout, serving.Stderr = io.Discard, os.Stderr
	if err := serving.Start(); err != nil {
		t.Fatal(err)
	}
	done := make(chan error, 1)
	go func() { done <- serving.Wait(); close(done) }()
	t.Cleanup(func() { _ = serving.Process.Kill(); <-done })
	if err := gateway.WaitForGateway(t.Context(), freshGateway); err != nil {
		t.Fatal(err)
	}
	for _, path := range []string{"state.db", "state.db-wal", "state.db-shm", "network/gateway.lock", "network/node.json"} {
		checkPrivateBootstrapPath(t, filepath.Join(freshGateway, path), false)
	}
	checkPrivateBootstrapPath(t, freshGateway, true)
	checkPrivateBootstrapPath(t, filepath.Join(freshGateway, "network"), true)
	body, err := gateway.NodeRequest(t.Context(), freshGateway, "GET", "/api/identity")
	if err != nil {
		t.Fatal(err)
	}
	var identity struct{ Node struct{ ID string } }
	if err := json.Unmarshal(body, &identity); err != nil {
		t.Fatal(err)
	}
	if output, err := run(freshGateway, "gateway", "stop"); err != nil {
		t.Fatalf("stop fresh native gateway: %v %s", err, output)
	}
	select {
	case err := <-done:
		if err != nil {
			t.Fatal(err)
		}
	case <-time.After(5 * time.Second):
		t.Fatal("fresh native gateway did not exit")
	}
	if _, err := network.LoadNode(freshGateway); !os.IsNotExist(err) {
		t.Fatalf("gateway record persisted after stop: %v", err)
	}
	checkPrivateBootstrapPath(t, filepath.Join(freshGateway, "network", "disabled"), false)

	canonicalHome := filepath.Join(root, "go")
	canonical, err := state.Open(canonicalHome)
	if err != nil {
		t.Fatal(err)
	}
	if err := canonical.Close(); err != nil {
		t.Fatal(err)
	}
	schema := func(stateHome string) string {
		t.Helper()
		dsn := "file:" + url.PathEscape(filepath.ToSlash(filepath.Join(stateHome, "state.db"))) + "?mode=ro"
		db, err := driver.Open(dsn)
		if err != nil {
			t.Fatal(err)
		}
		defer db.Close()
		var result string
		if err := db.QueryRow("SELECT group_concat(sql,char(10) ORDER BY name) FROM sqlite_schema").Scan(&result); err != nil {
			t.Fatal(err)
		}
		return result
	}
	canonicalSchema := schema(canonicalHome)
	for _, stateHome := range []string{home, freshGateway} {
		if schema(stateHome) != canonicalSchema {
			t.Fatalf("schema after native startup differs from Go in %s", stateHome)
		}
		store, err := state.Open(stateHome)
		if err != nil {
			t.Fatal(err)
		}
		t.Cleanup(func() { _ = store.Close() })
		site, err := store.SiteID(t.Context())
		if err != nil {
			t.Fatal(err)
		}
		nodeID, err := store.NodeID(t.Context())
		if err != nil || nodeID != "site:"+hex.EncodeToString(site) || len(site) != 16 {
			t.Fatalf("local identity %q / %x: %v", nodeID, site, err)
		}
		if stateHome == freshGateway && identity.Node.ID != nodeID {
			t.Fatalf("identity served %q, Go reopened %q", identity.Node.ID, nodeID)
		}
		if err := store.Close(); err != nil {
			t.Fatal(err)
		}
	}
	hash := sha256.Sum256([]byte(canonicalSchema))
	recordGoParity(t, "bootstrap.json", map[string]any{"schema_sha256": hex.EncodeToString(hash[:]), "identity_prefix": "site:"})
}
