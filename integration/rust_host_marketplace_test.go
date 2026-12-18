package integration

import (
	"archive/tar"
	"bytes"
	"compress/gzip"
	"context"
	"crypto/ecdsa"
	"crypto/elliptic"
	"crypto/rand"
	"crypto/tls"
	"crypto/x509"
	"crypto/x509/pkix"
	"encoding/pem"
	"fmt"
	"io"
	"math/big"
	"net"
	"net/http"
	"net/http/cgi"
	"net/http/httptest"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"slices"
	"strings"
	"sync/atomic"
	"testing"
	"time"

	gitclient "github.com/go-git/go-git/v5/plumbing/transport/client"
	githttp "github.com/go-git/go-git/v5/plumbing/transport/http"
	"github.com/olegpustovit/agentpack/internal/github"
	"github.com/olegpustovit/agentpack/internal/lockfile"
	packSync "github.com/olegpustovit/agentpack/internal/sync"
)

func testRustMarketplaceAddAll(t *testing.T, root string, run func(*testing.T, []string) (int, string, string)) {
	t.Helper()
	gitHandler, gitTag := marketplaceGit(t)
	good, bad := strings.Repeat("a", 40), strings.Repeat("b", 40)
	files := map[string]string{
		"one/.claude-plugin/plugin.json": "{\"name\":\"one\",\"version\":\"1.0.0\"}",
		"two/.claude-plugin/plugin.json": "{\"name\":\"two\",\"version\":\"1.0.0\"}",
	}
	archives := map[string][]byte{}
	for commit, plugins := range map[string]string{
		good: "[{\"name\":\"two\",\"source\":\"./two\"},{\"name\":\"one\",\"source\":\"./one\"}]",
		bad:  "[{\"name\":\"one\",\"source\":\"./one\"},{\"name\":\"registry\",\"source\":{\"source\":\"npm\",\"package\":\"fixture\"}}]",
	} {
		files[".claude-plugin/marketplace.json"] = "{\"name\":\"fixture\",\"plugins\":" + plugins + "}"
		archives["/acme/market/tar.gz/"+commit] = makeMarketplaceArchive(t, files)
	}
	archives["/acme/parent/tar.gz/"+good] = makeMarketplaceArchive(t, map[string]string{
		".claude-plugin/plugin.json": "{\"name\":\"parent\"}",
		"agentpack.toml":             "name = 'parent'\n[dependencies]\n'github.com/acme/market/one' = { commit = '" + bad + "' }\n",
	})
	const fixtureToken = "agentpack-codeload-fixture"
	privateArchive := "/acme/private/tar.gz/" + good
	archives[privateArchive] = archives["/acme/market/tar.gz/"+good]
	retryArchive := "/acme/retry/tar.gz/" + good
	archives[retryArchive] = archives[privateArchive]
	var refQueries, tagQueries, privateQueries, retryQueries, gitQueries atomic.Int32
	recordGoParity(t, "archives.json", []map[string][]byte{archives})
	backend, transport := marketplaceUpstream(t, root, func(w http.ResponseWriter, r *http.Request) {
		if r.Host == "github.com" && strings.HasPrefix(r.URL.Path, "/acme/fallback.git/") && gitHandler != nil {
			gitQueries.Add(1)
			gitHandler.ServeHTTP(w, r)
			return
		}
		if r.Method != http.MethodGet {
			http.Error(w, "unexpected fixture request", http.StatusBadGateway)
			return
		}
		if r.Host == "codeload.github.com" && len(archives[r.URL.Path]) != 0 {
			if r.URL.Path == retryArchive {
				switch retryQueries.Add(1) % 3 {
				case 1:
					http.Error(w, "rate limited", http.StatusTooManyRequests)
					return
				case 2:
					http.Error(w, "upstream unavailable", http.StatusBadGateway)
					return
				}
			}
			if r.URL.Path == privateArchive {
				attempt := privateQueries.Add(1)
				if attempt%2 == 1 {
					if r.Header.Get("Authorization") != "" {
						t.Error("codeload sent credentials on its anonymous attempt")
					}
					http.Error(w, "private fixture", http.StatusNotFound)
					return
				}
				if r.Header.Get("Authorization") != "Bearer "+fixtureToken {
					http.Error(w, "missing fixture credentials", http.StatusUnauthorized)
					return
				}
			}
			w.Header().Set("Content-Type", "application/gzip")
			_, _ = w.Write(archives[r.URL.Path])
			return
		}
		if r.Host == "codeload.github.com" && strings.HasPrefix(r.URL.Path, "/acme/fallback/tar.gz/") {
			http.Error(w, "archive unavailable", http.StatusNotFound)
			return
		}
		switch r.URL.Path {
		case "/repos/acme/market/commits/from-go", "/repos/acme/market/commits/from-rust":
			refQueries.Add(1)
			fmt.Fprintf(w, `{"sha":%q}`, good)
		case "/repos/acme/market/tags":
			tagQueries.Add(1)
			fmt.Fprintf(w, `[{"name":"v2.0.0","commit":{"sha":%q}},{"name":"v1.2.0","commit":{"sha":%q}}]`, bad, good)
		default:
			http.Error(w, "unexpected fixture request", http.StatusBadGateway)
		}
	})
	// The Rust CLI uses production GitHub URLs and trusts only the fixture certificate.
	proxy := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.Method != http.MethodConnect || r.Host != "codeload.github.com:443" && r.Host != "api.github.com:443" && r.Host != "github.com:443" {
			http.Error(w, "unexpected fixture request", http.StatusBadGateway)
			return
		}
		upstream, err := net.DialTimeout("tcp", backend, 2*time.Second)
		if err != nil {
			http.Error(w, "connect to fixture", http.StatusBadGateway)
			return
		}
		defer upstream.Close()
		client, buffer, err := http.NewResponseController(w).Hijack()
		if err != nil {
			return
		}
		defer client.Close()
		if _, err := buffer.WriteString("HTTP/1.1 200 Connection Established\r\n\r\n"); err != nil || buffer.Flush() != nil {
			return
		}
		done := make(chan struct{})
		go func() {
			defer close(done)
			_, _ = io.Copy(upstream, buffer)
			_ = upstream.Close()
		}()
		_, _ = io.Copy(client, upstream)
		_ = client.Close()
		<-done
	}))
	t.Cleanup(proxy.Close)
	t.Setenv("ALL_PROXY", proxy.URL)
	t.Setenv("HTTPS_PROXY", proxy.URL)
	t.Setenv("PATH", t.TempDir())
	for _, key := range []string{"NO_PROXY", "no_proxy", "SSL_CERT_DIR"} {
		t.Setenv(key, "")
	}

	for _, engine := range []string{"go", "rust"} {
		dir := filepath.Join(root, "market-"+engine)
		if err := os.Mkdir(dir, 0700); err != nil {
			t.Fatal(err)
		}
		setParityAgentpackHome(t, root, "market-home-"+engine)
		manifest, lock := filepath.Join(dir, "agentpack.toml"), filepath.Join(dir, "pack.lock")
		original := []byte("name = \"fixture\"\nversion = \"1.0.0\"\n\n[dependencies]\n")
		if err := os.WriteFile(manifest, original, 0600); err != nil {
			t.Fatal(err)
		}
		service := packSync.Service{Client: &http.Client{Transport: transport}}
		for _, commit := range []string{bad, good} {
			spec := "acme/market@" + commit
			switch engine {
			case "go":
				added, err := service.AddAll(t.Context(), dir, spec)
				if commit == good && (err != nil || len(added) != 2) || commit == bad && (err == nil || !strings.Contains(err.Error(), "npm")) {
					t.Fatalf("Go add %s: %v, %v", spec, added, err)
				}
			case "rust":
				code, out, err := run(t, []string{"--definition-root", dir, "--no-progress", "add", spec})
				want := "Adding: " + spec + "\nThe marketplace lists 2 plugins; added each one.\n"
				for _, name := range []string{"one", "two"} {
					want += "Recorded github.com/acme/market/" + name + " in agentpack.toml and refreshed pack.lock.\n"
				}
				if commit == good && (code != 0 || out != want || err != "") || commit == bad && (code != 1 || !strings.Contains(err, "npm")) {
					t.Fatalf("Rust add %s: exit=%d, stdout=%q, stderr=%q", spec, code, out, err)
				}
			}
			if commit == bad {
				if data, err := os.ReadFile(manifest); err != nil || !bytes.Equal(data, original) {
					t.Fatalf("%s modified the manifest after a failed add: %q, %v", engine, data, err)
				}
				if _, err := os.Stat(lock); !os.IsNotExist(err) {
					t.Fatalf("%s wrote a lock after a failed add: %v", engine, err)
				}
			}
		}
	}
	want := make(map[string]string)
	for _, name := range []string{"agentpack.toml", "pack.lock"} {
		goData, goErr := os.ReadFile(filepath.Join(root, "market-go", name))
		rustData, rustErr := os.ReadFile(filepath.Join(root, "market-rust", name))
		want[name] = string(goData)
		if goErr != nil || rustErr != nil || !bytes.Equal(goData, rustData) {
			t.Errorf("%s mismatch\nGo (%v):\n%s\nRust (%v):\n%s", name, goErr, goData, rustErr, rustData)
		}
	}
	recordGoParity(t, "definitions.json", []map[string]string{want})
	t.Run("named_plugin_and_shared_refs", func(t *testing.T) {
		if os.Getenv("AGENTPACK_RUST_DB") == "" {
			t.Skip("requires pinned DB for shared index")
		}
		setParityAgentpackHome(t, root, "shared-ref-home")
		client := &http.Client{Transport: transport}
		for _, ref := range []string{"from-go", "from-rust"} {
			if ref == "from-go" {
				if got, err := github.ResolveRef(t.Context(), client, "acme", "market", ref, false); err != nil || got != good {
					t.Fatalf("Go warm ref %s: %q, %v", ref, got, err)
				}
			}
			dir := filepath.Join(root, "market-"+ref)
			if err := os.Mkdir(dir, 0700); err != nil {
				t.Fatal(err)
			}
			if err := os.WriteFile(filepath.Join(dir, "agentpack.toml"), []byte("name = \"fixture\"\n[dependencies]\n"), 0600); err != nil {
				t.Fatal(err)
			}
			spec := "acme/market@" + ref
			code, out, stderr := run(t, []string{"--definition-root", dir, "--no-progress", "add", "--plugin", "one", spec})
			want := "Adding: plugin one of marketplace " + spec + "\nRecorded github.com/acme/market/one in agentpack.toml and refreshed pack.lock.\n"
			if code != 0 || out != want || stderr != "" {
				t.Fatalf("Rust add %s: exit=%d, stdout=%q, stderr=%q", spec, code, out, stderr)
			}
			if got, err := github.ResolveRef(t.Context(), client, "acme", "market", ref, false); err != nil || got != good {
				t.Fatalf("Go read ref %s: %q, %v", ref, got, err)
			}
			locked, err := lockfile.Load(dir)
			if err != nil || len(locked.Packages) != 1 || locked.Packages[0].Module != "github.com/acme/market/one" || locked.Packages[0].Commit != good {
				t.Fatalf("selected plugin lock: %+v, %v", locked, err)
			}
			before := map[string][]byte{}
			for _, name := range []string{"agentpack.toml", "pack.lock"} {
				data, err := os.ReadFile(filepath.Join(dir, name))
				if err != nil {
					t.Fatal(err)
				}
				before[name] = data
			}
			service := packSync.Service{Client: client}
			if _, err := service.AddPlugin(t.Context(), dir, spec, "one"); err != nil {
				t.Fatal(err)
			}
			for name, want := range before {
				got, err := os.ReadFile(filepath.Join(dir, name))
				if err != nil || !bytes.Equal(got, want) {
					t.Fatalf("Go changed the Rust-written %s: %v\nGo: %s\nRust: %s", name, err, got, want)
				}
			}
		}
		if runtime.GOOS != "windows" {
			index := filepath.Join(os.Getenv("AGENTPACK_HOME"), "cache", "index.db")
			if err := os.Chmod(index, 0400); err != nil {
				t.Fatal(err)
			}
			dir := filepath.Join(root, "market-from-go")
			service := packSync.Service{Client: client}
			_, err := service.AddPlugin(t.Context(), dir, "acme/market@from-go", "absent")
			code, _, stderr := run(t, []string{"--definition-root", dir, "--quiet", "add", "--plugin", "absent", "acme/market@from-go"})
			if err == nil || !strings.Contains(err.Error(), "no plugin named") || code != 1 || !strings.Contains(stderr, "no plugin named") {
				t.Fatalf("read-only cache lookup: Go %v, Rust exit %d: %s", err, code, stderr)
			}
		}
		if got := refQueries.Load(); got != 2 {
			t.Fatalf("expected one ref request from each host, got %d", got)
		}
	})
	t.Run("shared_tags", func(t *testing.T) {
		if os.Getenv("AGENTPACK_RUST_DB") == "" {
			t.Skip("requires pinned DB for shared index")
		}
		client := &http.Client{Transport: transport}
		for _, first := range []string{"go", "rust"} {
			setParityAgentpackHome(t, root, "shared-tag-home-"+first)
			tagList := func() {
				t.Helper()
				tags, err := github.ListTags(t.Context(), client, "acme", "market", false)
				if err != nil || len(tags) != 2 || tags[0].Name != "v1.2.0" || tags[0].SHA != good {
					t.Fatalf("Go read tags: %+v, %v", tags, err)
				}
			}
			if first == "go" {
				tagList()
			}
			dir := filepath.Join(root, "market-tags-"+first)
			if err := os.Mkdir(dir, 0700); err != nil {
				t.Fatal(err)
			}
			const definition = "name = \"fixture\"\n[dependencies]\n\"github.com/acme/market/one\" = {version = \"^1.0.0\"}\n"
			if err := os.WriteFile(filepath.Join(dir, "agentpack.toml"), []byte(definition), 0600); err != nil {
				t.Fatal(err)
			}
			code, out, stderr := run(t, []string{"--definition-root", dir, "--quiet", "lock"})
			if code != 0 || out != "" || stderr != "" {
				t.Fatalf("Rust lock: exit=%d, stdout=%q, stderr=%q", code, out, stderr)
			}
			locked, err := lockfile.Load(dir)
			if err != nil || len(locked.Packages) != 1 || locked.Packages[0].Commit != good {
				t.Fatalf("Rust semver selection: %+v, %v", locked, err)
			}
			tagList()
		}
		if got := tagQueries.Load(); got != 2 {
			t.Fatalf("expected one tag request from each host, got %d", got)
		}
	})
	t.Run("resolve_graph", func(t *testing.T) {
		service := packSync.Service{Client: &http.Client{Transport: transport}}
		var want [][]byte
		for _, host := range []string{"go", "rust"} {
			dir := filepath.Join(root, "resolve-graph-"+host)
			if err := os.Mkdir(dir, 0700); err != nil {
				t.Fatal(err)
			}
			setParityAgentpackHome(t, root, "resolve-graph-home-"+host)
			for i, fixture := range []struct{ deps, commit string }{
				{"'github.com/acme/market/one' = { version = '>= 1.0.0 < 2.0.0' }\n", good},
				{"'github.com/acme/market/one' = { version = '1.0.0 - 2.0.0, != 2.0.0' }\n", good},
				{"'github.com/acme/market/one' = { tag = 'v2.0.0' }\n", bad},
				{"'github.com/acme/market/one' = { version = '^1.0.0' }\n'github.com/acme/parent' = { commit = '" + good + "' }\n", bad},
			} {
				manifest := "name = 'resolution'\n[dependencies]\n" + fixture.deps
				if err := os.WriteFile(filepath.Join(dir, "agentpack.toml"), []byte(manifest), 0600); err != nil {
					t.Fatal(err)
				}
				if host == "go" {
					if _, err := service.LockWithOptions(t.Context(), dir, packSync.LockOptions{}); err != nil {
						t.Fatal(err)
					}
				} else if code, out, stderr := run(t, []string{"--definition-root", dir, "--quiet", "lock"}); code != 0 || out != "" {
					t.Fatalf("Rust resolve step %d: exit=%d, stdout=%q, stderr=%q", i, code, out, stderr)
				}
				locked, err := lockfile.Load(dir)
				if err != nil || !slices.ContainsFunc(locked.Packages, func(pkg lockfile.Package) bool {
					return pkg.Module == "github.com/acme/market/one" && pkg.Direct && pkg.Commit == fixture.commit
				}) {
					t.Fatalf("%s resolve step %d: %+v, %v", host, i, locked, err)
				}
				data, err := os.ReadFile(filepath.Join(dir, "pack.lock"))
				if err != nil {
					t.Fatal(err)
				}
				if host == "go" {
					want = append(want, data)
				} else if !bytes.Equal(data, want[i]) {
					t.Fatalf("step %d lock differs\nGo: %s\nRust: %s", i, want[i], data)
				}
			}
		}
	})
	for _, variant := range []struct {
		name, repo string
		queries    *atomic.Int32
		attempts   int32
	}{
		{"archive_authentication", "private", &privateQueries, 2},
		{"archive_retries", "retry", &retryQueries, 3},
	} {
		t.Run(variant.name, func(t *testing.T) {
			t.Setenv("GITHUB_TOKEN", fixtureToken)
			service := packSync.Service{Client: &http.Client{Transport: transport}}
			spec := "acme/" + variant.repo + "/one@" + good
			for _, host := range []string{"go", "rust"} {
				dir := filepath.Join(root, "market-"+variant.repo+"-"+host)
				if err := os.Mkdir(dir, 0700); err != nil {
					t.Fatal(err)
				}
				setParityAgentpackHome(t, root, variant.repo+"-archive-home-"+host)
				if err := os.WriteFile(filepath.Join(dir, "agentpack.toml"), []byte("name = \"fixture\"\n[dependencies]\n"), 0600); err != nil {
					t.Fatal(err)
				}
				if host == "go" {
					if _, err := service.Add(t.Context(), dir, spec); err != nil {
						t.Fatal(err)
					}
				} else if code, out, stderr := run(t, []string{"--definition-root", dir, "--quiet", "add", spec}); code != 0 || out != "" || stderr != "" {
					t.Fatalf("Rust archive: exit=%d, stdout=%q, stderr=%q", code, out, stderr)
				}
				locked, err := lockfile.Load(dir)
				if err != nil || len(locked.Packages) != 1 || locked.Packages[0].Commit != good {
					t.Fatalf("%s archive lock: %+v, %v", host, locked, err)
				}
			}
			if got := variant.queries.Load(); got != 2*variant.attempts {
				t.Fatalf("expected %d archive requests from each host, got %d total", variant.attempts, got)
			}
		})
	}
	t.Run("git_archive_fallback", func(t *testing.T) {
		if gitHandler == nil {
			t.Skip("requires Git to build the fixture repository")
		}
		client := &http.Client{Transport: transport}
		previous := gitclient.Protocols["https"]
		gitclient.InstallProtocol("https", githttp.NewClient(client))
		t.Cleanup(func() { gitclient.InstallProtocol("https", previous) })
		var want []byte
		for _, host := range []string{"go", "rust"} {
			setParityAgentpackHome(t, root, "git-archive-"+host)
			dir := filepath.Join(root, "git-fallback-"+host)
			if err := os.Mkdir(dir, 0700); err != nil {
				t.Fatal(err)
			}
			if err := os.WriteFile(filepath.Join(dir, "agentpack.toml"), []byte("name = 'git fallback'\n[dependencies]\n"), 0600); err != nil {
				t.Fatal(err)
			}
			spec := "acme/fallback@" + gitTag
			if host == "go" {
				service := packSync.Service{Client: client}
				if _, err := service.Add(t.Context(), dir, spec); err != nil {
					t.Fatal(err)
				}
			} else if code, out, stderr := run(t, []string{"--definition-root", dir, "--quiet", "add", spec}); code != 0 || out != "" || stderr != "" {
				t.Fatalf("Rust Git archive fallback: exit=%d, stdout=%q, stderr=%q", code, out, stderr)
			}
			data, err := os.ReadFile(filepath.Join(dir, "pack.lock"))
			if err != nil {
				t.Fatal(err)
			}
			if host == "go" {
				want = data
			} else if !bytes.Equal(data, want) {
				t.Fatalf("Git fallback lock differs\nGo: %s\nRust: %s", want, data)
			}
		}
		if got := gitQueries.Load(); got < 4 {
			t.Fatalf("expected both hosts to use Git fetch, got %d requests", got)
		}
	})
}

func marketplaceGit(t *testing.T) (http.Handler, string) {
	t.Helper()
	git, err := exec.LookPath("git")
	if err != nil {
		return nil, ""
	}
	checkout := t.TempDir()
	run := func(args ...string) string {
		t.Helper()
		cmd := exec.CommandContext(t.Context(), git, args...)
		cmd.Dir = checkout
		cmd.Env = append(os.Environ(), "GIT_CONFIG_NOSYSTEM=1", "GIT_CONFIG_GLOBAL="+os.DevNull)
		out, err := cmd.CombinedOutput()
		if err != nil {
			t.Fatalf("git %v: %v: %s", args, err, out)
		}
		return strings.TrimSpace(string(out))
	}
	run("init", "-q")
	if err := os.Mkdir(filepath.Join(checkout, ".claude-plugin"), 0700); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(checkout, ".claude-plugin", "plugin.json"), []byte("{\"name\":\"fallback\"}"), 0600); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(checkout, "tool.sh"), []byte("#!/bin/sh\necho fixture\n"), 0700); err != nil {
		t.Fatal(err)
	}
	if runtime.GOOS != "windows" {
		if err := os.Symlink("tool.sh", filepath.Join(checkout, "tool-link")); err != nil {
			t.Fatal(err)
		}
	}
	run("add", ".")
	run("-c", "user.name=Fixture", "-c", "user.email=fixture@example.test", "-c", "commit.gpgsign=false", "commit", "-qm", "fixture")
	const tag = "v1.2.3"
	run("-c", "user.name=Fixture", "-c", "user.email=fixture@example.test", "-c", "tag.gpgsign=false", "tag", "-am", "fixture tag", tag)
	root := t.TempDir()
	if err := os.Mkdir(filepath.Join(root, "acme"), 0700); err != nil {
		t.Fatal(err)
	}
	repository := filepath.Join(root, "acme", "fallback.git")
	run("clone", "--quiet", "--bare", checkout, repository)
	run("--git-dir", repository, "config", "uploadpack.allowTipSHA1InWant", "true")
	return &cgi.Handler{Path: git, Args: []string{"http-backend"}, Dir: root, Env: []string{
		"GIT_PROJECT_ROOT=" + root, "GIT_HTTP_EXPORT_ALL=1", "GIT_CONFIG_NOSYSTEM=1", "GIT_CONFIG_GLOBAL=" + os.DevNull,
	}}, tag
}

func makeMarketplaceArchive(t *testing.T, files map[string]string) []byte {
	t.Helper()
	var result bytes.Buffer
	zip := gzip.NewWriter(&result)
	writer := tar.NewWriter(zip)
	for name, body := range files {
		if err := writer.WriteHeader(&tar.Header{Name: "archive/" + name, Mode: 0644, Size: int64(len(body))}); err != nil {
			t.Fatal(err)
		}
		if _, err := io.WriteString(writer, body); err != nil {
			t.Fatal(err)
		}
	}
	if err := writer.Close(); err != nil {
		t.Fatal(err)
	}
	if err := zip.Close(); err != nil {
		t.Fatal(err)
	}
	return result.Bytes()
}

func marketplaceUpstream(t *testing.T, root string, handler http.HandlerFunc) (string, *http.Transport) {
	t.Helper()
	caKey, err := ecdsa.GenerateKey(elliptic.P256(), rand.Reader)
	if err != nil {
		t.Fatal(err)
	}
	private, err := ecdsa.GenerateKey(elliptic.P256(), rand.Reader)
	if err != nil {
		t.Fatal(err)
	}
	now := time.Now()
	issuer := x509.Certificate{
		SerialNumber: big.NewInt(1), Subject: pkix.Name{CommonName: "Agentpack marketplace fixture CA"},
		NotBefore: now.Add(-time.Hour), NotAfter: now.Add(time.Hour),
		KeyUsage: x509.KeyUsageCertSign, IsCA: true, BasicConstraintsValid: true,
	}
	rootDER, err := x509.CreateCertificate(rand.Reader, &issuer, &issuer, &caKey.PublicKey, caKey)
	if err != nil {
		t.Fatal(err)
	}
	template := x509.Certificate{
		SerialNumber: big.NewInt(2), DNSNames: []string{"codeload.github.com", "api.github.com", "github.com"},
		NotBefore: issuer.NotBefore, NotAfter: issuer.NotAfter,
		KeyUsage: x509.KeyUsageDigitalSignature, ExtKeyUsage: []x509.ExtKeyUsage{x509.ExtKeyUsageServerAuth},
	}
	der, err := x509.CreateCertificate(rand.Reader, &template, &issuer, &private.PublicKey, caKey)
	if err != nil {
		t.Fatal(err)
	}
	ca := pem.EncodeToMemory(&pem.Block{Type: "CERTIFICATE", Bytes: rootDER})
	caFile := filepath.Join(root, "marketplace-ca.pem")
	if err := os.WriteFile(caFile, ca, 0600); err != nil {
		t.Fatal(err)
	}
	t.Setenv("SSL_CERT_FILE", caFile)
	pool := x509.NewCertPool()
	if !pool.AppendCertsFromPEM(ca) {
		t.Fatal("load fixture trust root")
	}
	server := httptest.NewUnstartedServer(handler)
	server.TLS = &tls.Config{Certificates: []tls.Certificate{{Certificate: [][]byte{der}, PrivateKey: private}}}
	server.StartTLS()
	t.Cleanup(server.Close)
	backend := server.Listener.Addr().String()
	transport := &http.Transport{
		TLSClientConfig: &tls.Config{RootCAs: pool},
		DialContext: func(ctx context.Context, network, addr string) (net.Conn, error) {
			if addr != "codeload.github.com:443" && addr != "api.github.com:443" && addr != "github.com:443" {
				return nil, fmt.Errorf("unexpected fixture request to %s", addr)
			}
			return (&net.Dialer{}).DialContext(ctx, network, backend)
		},
	}
	t.Cleanup(transport.CloseIdleConnections)
	return backend, transport
}
