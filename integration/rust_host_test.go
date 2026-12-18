package integration

import (
	"bufio"
	"crypto/sha256"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"mime"
	"mime/multipart"
	"net/http"
	"net/http/httptest"
	"os"
	"os/exec"
	"path/filepath"
	"reflect"
	"runtime"
	"strings"
	"testing"
	"time"

	"github.com/olegpustovit/agentpack/internal/cache"
	"github.com/olegpustovit/agentpack/internal/gateway"
	"github.com/olegpustovit/agentpack/internal/lockfile"
)

func rustParityLibraryName(name string) string {
	return "libap_" + name + map[string]string{"linux": ".so", "darwin": ".dylib", "windows": ".dll"}[runtime.GOOS]
}

func rustHost(t *testing.T) string {
	t.Helper()
	host := os.Getenv("AGENTPACK_RUST_HOST")
	if host == "" {
		t.Skip("set AGENTPACK_RUST_HOST to the test candidate")
	}
	return host
}

func TestRustStaticGoParity(t *testing.T) {
	host := rustHost(t)
	build := t.TempDir()
	if err := os.Mkdir(filepath.Join(build, "assets"), 0700); err != nil {
		t.Fatal(err)
	}
	for name, body := range map[string]string{
		"index.html": "<html>app</html>", "assets/asset.js": "console.log(1)", "assets/asset.js.gz": "gzip fixture", "assets/empty.js": "",
	} {
		if err := os.WriteFile(filepath.Join(build, name), []byte(body), 0600); err != nil {
			t.Fatal(err)
		}
	}
	t.Setenv("AGENTPACK_UI", build)
	goServer := httptest.NewServer(gateway.WebAssets())
	t.Cleanup(goServer.Close)
	command := exec.CommandContext(t.Context(), host, "serve-ui", "127.0.0.1:0")
	stdout, err := command.StdoutPipe()
	if err != nil {
		t.Fatal(err)
	}
	command.Stderr = os.Stderr
	if err := command.Start(); err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { _ = command.Process.Kill(); _ = command.Wait() })
	rustURL, err := bufio.NewReader(stdout).ReadString('\n')
	if err != nil {
		t.Fatal(err)
	}
	rustURL = strings.TrimSpace(rustURL)
	client := &http.Client{Timeout: 2 * time.Second, Transport: &http.Transport{DisableCompression: true}}
	t.Cleanup(client.CloseIdleConnections)
	var observations []goParityHTTP
	for _, test := range []struct {
		method, path string
		header       map[string]string
	}{
		{"GET", "/library/package/github.com/x", nil},
		{"HEAD", "/assets/asset.js", nil},
		{"GET", "/assets/asset.js", map[string]string{"Range": "bytes=0-6"}},
		{"HEAD", "/assets/asset.js", map[string]string{"Range": "bytes=-3"}},
		{"GET", "/assets/asset.js", map[string]string{"Range": "bytes=0-1,12-13"}},
		{"GET", "/assets/asset.js", map[string]string{"Range": "bytes=2-99,99-"}},
		{"GET", "/assets/asset.js", map[string]string{"Range": "bytes=0-13,1-13"}},
		{"GET", "/assets/asset.js", map[string]string{"Range": "bytes=99-"}},
		{"GET", "/assets/empty.js", map[string]string{"Range": "bytes=99-"}},
		{"GET", "/assets/asset.js", map[string]string{"Range": "bogus"}},
		{"GET", "/assets/asset.js", map[string]string{"If-Match": "\"x\"", "If-None-Match": "*"}},
		{"GET", "/assets/asset.js", map[string]string{"If-Match": "*", "If-None-Match": "W/\"x\", *", "Accept-Encoding": "gzip"}},
		{"GET", "/assets/asset.js", map[string]string{"If-Modified-Since": "Wed, 21 Oct 2015 07:28:00 GMT", "If-Unmodified-Since": "Wed, 21 Oct 2015 07:28:00 GMT"}},
		{"GET", "/assets/asset.js", map[string]string{"Range": "bytes=0-2", "If-Range": "\"x\""}},
		{"GET", "/assets/asset.js", map[string]string{"Range": "bytes=0-2", "Accept-Encoding": "gzip"}},
	} {
		want := requestAsset(t, client, goServer.URL, test.method, test.path, test.header)
		observations = append(observations, goParityHTTP{Method: test.method, Path: test.path, Request: test.header, Status: want.status, Headers: want.headers, Body: want.body})
		got := requestAsset(t, client, rustURL, test.method, test.path, test.header)
		if !reflect.DeepEqual(got, want) {
			t.Errorf("%s %s %v\nRust: %+v\nGo:   %+v", test.method, test.path, test.header, got, want)
		}
	}
	recordGoParity(t, "http.json", observations)
}

type assetResponse struct {
	status  int
	headers []string
	body    []string
}

func requestAsset(t *testing.T, client *http.Client, url, method, path string, headers map[string]string) assetResponse {
	t.Helper()
	request, err := http.NewRequestWithContext(t.Context(), method, url+path, nil)
	if err != nil {
		t.Fatal(err)
	}
	for name, value := range headers {
		request.Header.Set(name, value)
	}
	response, err := client.Do(request)
	if err != nil {
		t.Fatal(err)
	}
	defer response.Body.Close()
	actual := assetResponse{status: response.StatusCode}
	for _, name := range []string{"Accept-Ranges", "Content-Range", "Content-Encoding", "Cache-Control", "Vary", "ETag", "Last-Modified"} {
		actual.headers = append(actual.headers, response.Header.Get(name))
	}
	contentType := response.Header.Get("Content-Type")
	media, params, _ := mime.ParseMediaType(contentType)
	if media == "multipart/byteranges" {
		actual.headers = append(actual.headers, media)
		parts := multipart.NewReader(response.Body, params["boundary"])
		for {
			part, err := parts.NextPart()
			if err == io.EOF {
				break
			}
			if err != nil {
				t.Fatal(err)
			}
			data, err := io.ReadAll(part)
			if err != nil {
				t.Fatal(err)
			}
			actual.body = append(actual.body, part.Header.Get("Content-Range"), strings.ToLower(part.Header.Get("Content-Type")), string(data))
		}
	} else {
		actual.headers = append(actual.headers, strings.ToLower(contentType))
		body, err := io.ReadAll(response.Body)
		if err != nil {
			t.Fatal(err)
		}
		actual.body = []string{string(body)}
	}
	return actual
}

func TestRustPMGoParity(t *testing.T) {
	host := rustHost(t)
	library := os.Getenv("AGENTPACK_RUST_PM")
	if library == "" {
		t.Skip("set AGENTPACK_RUST_PM to the real PM dylib")
	}
	root := t.TempDir()
	assertHomes := isolateParityHomes(t, root)
	home := os.Getenv("AGENTPACK_HOME")
	binary := filepath.Join(root, "bin", filepath.Base(host))
	if err := os.MkdirAll(filepath.Dir(binary), 0700); err != nil {
		t.Fatal(err)
	}
	copyParityFile(t, host, binary, 0700)
	libPath := filepath.Join(root, "agentpack-libs", "pm", "1.2.3", rustParityLibraryName("pm"))
	if err := os.MkdirAll(filepath.Dir(libPath), 0700); err != nil {
		t.Fatal(err)
	}
	bytes := copyParityFile(t, library, libPath, 0700)
	hash := fmt.Sprintf("%x", sha256.Sum256(bytes))
	pin := fmt.Sprintf(`{"abi_major":1,"libraries":[{"name":"pm","version":"1.2.3","sha256":{"%s/%s":"%s"}}]}`, runtime.GOOS, runtime.GOARCH, hash)
	if err := os.WriteFile(filepath.Join(root, "release-manifest.json"), []byte(pin), 0600); err != nil {
		t.Fatal(err)
	}
	run := func(args ...string) (string, error) {
		assertHomes(t)
		output, err := exec.CommandContext(t.Context(), binary, append([]string{"pm"}, args...)...).CombinedOutput()
		return strings.TrimSpace(string(output)), err
	}
	// This package is identical on every replay target, including Windows.
	portable := t.TempDir()
	portableFile := filepath.Join(portable, "a.txt")
	if err := os.WriteFile(portableFile, []byte("alpha"), 0o600); err != nil {
		t.Fatal(err)
	}
	wantDigest, err := cache.TreeDigest(portable)
	if err != nil {
		t.Fatal(err)
	}
	for _, args := range [][]string{{"digest", portable}, {"verify", portable, wantDigest}} {
		if got, err := run(args...); err != nil || got != wantDigest {
			t.Fatalf("portable package %s: %q, %v", args[0], got, err)
		}
	}
	if err := os.WriteFile(portableFile, []byte("changed"), 0o600); err != nil {
		t.Fatal(err)
	}
	changed, err := cache.TreeDigest(portable)
	if err != nil {
		t.Fatal(err)
	}
	if got, err := run("verify", portable, wantDigest); err == nil || !strings.Contains(got, changed) || !strings.Contains(got, wantDigest) {
		t.Fatalf("portable package mismatch: %q, %v", got, err)
	}
	recordGoParity(t, "commands.json", []goParityCommand{
		{Args: []string{"pm", "digest", "$PACKAGE"}, Stdout: wantDigest + "\n"},
		{Args: []string{"pm", "verify", "$PACKAGE", wantDigest}, Stdout: wantDigest + "\n"},
		{Args: []string{"pm", "verify", "$PACKAGE", wantDigest}, ExitCode: 1, State: "changed", StderrContains: []string{wantDigest, changed}},
	})
	packageDir, err := cache.EntryDir("pm-parity")
	if err != nil {
		t.Fatal(err)
	}
	if err := os.MkdirAll(filepath.Join(packageDir, "b", "empty"), 0700); err != nil {
		t.Fatal(err)
	}
	for name, file := range map[string]struct {
		data string
		mode os.FileMode
	}{
		"a.txt": {"alpha\x00", 0600}, "b/é.txt": {"unicode", 0600}, "b/run": {"#!/bin/sh\n", 0700},
	} {
		if err := os.WriteFile(filepath.Join(packageDir, name), []byte(file.data), file.mode); err != nil {
			t.Fatal(err)
		}
	}
	if runtime.GOOS != "windows" {
		if err := os.Symlink("../a.txt", filepath.Join(packageDir, "b", "link")); err != nil {
			t.Fatal(err)
		}
	}
	expected, err := cache.TreeDigest(packageDir)
	if err != nil {
		t.Fatal(err)
	}
	if got, err := run("digest", packageDir); err != nil || got != expected {
		t.Fatalf("digest got %q %v, want %q", got, err, expected)
	}
	pkg := lockfile.Package{Module: "fixture", CacheKey: "pm-parity", ContentHash: expected}
	if err := cache.VerifyPackage(pkg); err != nil {
		t.Fatal(err)
	}
	if got, err := run("verify", packageDir, expected); err != nil || got != expected {
		t.Fatalf("verify got %q %v, want %q", got, err, expected)
	}
	if err := os.WriteFile(filepath.Join(packageDir, "a.txt"), []byte("changed"), 0600); err != nil {
		t.Fatal(err)
	}
	var mismatch *cache.IntegrityError
	if err := cache.VerifyPackage(pkg); !errors.As(err, &mismatch) {
		t.Fatalf("Go verification returned %v", err)
	}
	if got, err := run("verify", packageDir, expected); err == nil || !strings.Contains(got, mismatch.Actual) || !strings.Contains(got, expected) {
		t.Fatalf("mismatch got %q %v", got, err)
	}
	if got, err := run("verify", packageDir, "bad"); err == nil || !strings.Contains(got, "sha256-tree-v2") {
		t.Fatalf("malformed digest got %q %v", got, err)
	}
	if goParityFixtureDir(t) != "" {
		recordTree := func(kind, before, after string) {
			t.Helper()
			recordGoParity(t, "tree-"+kind+".json", []goParityCommand{
				{Args: []string{"pm", "digest", "$PACKAGE"}, Stdout: before + "\n"},
				{Args: []string{"pm", "verify", "$PACKAGE", before}, Stdout: before + "\n"},
				{Args: []string{"pm", "verify", "$PACKAGE", before}, ExitCode: 1, State: "changed", StderrContains: []string{before, after}},
			})
		}
		if runtime.GOOS != "windows" {
			recordTree("unix", expected, mismatch.Actual)
			// Compute the Windows tree without an executable bit or symbolic link.
			recordDir := t.TempDir()
			if err := os.Mkdir(filepath.Join(recordDir, "b"), 0700); err != nil {
				t.Fatal(err)
			}
			for _, name := range []string{"a.txt", "b/é.txt", "b/run"} {
				copyParityFile(t, filepath.Join(packageDir, name), filepath.Join(recordDir, name), 0600)
			}
			actual, err := cache.TreeDigest(recordDir)
			if err != nil {
				t.Fatal(err)
			}
			if err := os.WriteFile(filepath.Join(recordDir, "a.txt"), []byte("alpha\x00"), 0600); err != nil {
				t.Fatal(err)
			}
			original, err := cache.TreeDigest(recordDir)
			if err != nil {
				t.Fatal(err)
			}
			recordTree("windows", original, actual)
		} else {
			recordTree("windows", expected, mismatch.Actual)
		}
	}
	lockPath := filepath.Join(home, "libs.lock")
	if err := os.WriteFile(lockPath, []byte(`{"abi_major":0,"libraries":[],"pins":{}}`), 0600); err != nil {
		t.Fatal(err)
	}
	if got, err := run("digest", packageDir); err != nil || got != mismatch.Actual {
		t.Fatalf("empty home PM pin got %q %v", got, err)
	}
	if err := os.WriteFile(lockPath, []byte(`{"abi_major":"1","libraries":null}`), 0600); err != nil {
		t.Fatal(err)
	}
	if got, err := run("digest", packageDir); err == nil || !strings.Contains(got, "manifest ABI") {
		t.Fatalf("invalid home PM pin got %q %v", got, err)
	}
	var lock map[string]any
	if err := json.Unmarshal([]byte(pin), &lock); err != nil {
		t.Fatal(err)
	}
	lock["pins"] = map[string]any{}
	pinned := filepath.Join(home, "agentpack-libs", "pm", "1.2.3", hash, rustParityLibraryName("pm"))
	if err := os.MkdirAll(filepath.Dir(pinned), 0700); err != nil {
		t.Fatal(err)
	}
	copyParityFile(t, library, pinned, 0700)
	encoded, err := json.Marshal(lock)
	if err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(lockPath, encoded, 0600); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(libPath, []byte("changed library"), 0600); err != nil {
		t.Fatal(err)
	}
	if got, err := run("digest", packageDir); err != nil || got != mismatch.Actual {
		t.Fatalf("home pin got %q %v", got, err)
	}
	if err := os.WriteFile(pinned, []byte("changed pinned library"), 0600); err != nil {
		t.Fatal(err)
	}
	if got, err := run("digest", packageDir); err == nil || !strings.Contains(got, "SHA-256") {
		t.Fatalf("unverified pin got %q %v", got, err)
	}
}

func appendLaunchLibrary(t *testing.T, binary, name, library string) {
	t.Helper()
	root := filepath.Dir(binary)
	pinPath := filepath.Join(root, "release-manifest.json")
	pinData, err := os.ReadFile(pinPath)
	if err != nil {
		t.Fatal(err)
	}
	var pin struct {
		ABI       int              "json:\"abi_major\""
		Libraries []map[string]any "json:\"libraries\""
	}
	if err := json.Unmarshal(pinData, &pin); err != nil {
		t.Fatal(err)
	}
	libraryDir := filepath.Join(root, "agentpack-libs", name, "0.1.0")
	if err := os.MkdirAll(libraryDir, 0700); err != nil {
		t.Fatal(err)
	}
	data := copyParityFile(t, library, filepath.Join(libraryDir, rustParityLibraryName(name)), 0700)
	pin.Libraries = append(pin.Libraries, map[string]any{"name": name, "version": "0.1.0", "sha256": map[string]string{runtime.GOOS + "/" + runtime.GOARCH: fmt.Sprintf("%x", sha256.Sum256(data))}})
	pinData, err = json.Marshal(pin)
	if err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(pinPath, pinData, 0600); err != nil {
		t.Fatal(err)
	}
}

func copyParityFile(t *testing.T, source, destination string, mode os.FileMode) []byte {
	t.Helper()
	contents, err := os.ReadFile(source)
	if err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(destination, contents, mode); err != nil {
		t.Fatal(err)
	}
	return contents
}

func installFrozenHost(t *testing.T, host, library string) string {
	t.Helper()
	root := t.TempDir()
	binary := filepath.Join(root, "ap-host")
	if runtime.GOOS == "windows" {
		binary += ".exe"
	}
	copyParityFile(t, host, binary, 0700)
	libraryDir := filepath.Join(root, "agentpack-libs", "pm", "0.1.0")
	if err := os.MkdirAll(libraryDir, 0700); err != nil {
		t.Fatal(err)
	}
	data := copyParityFile(t, library, filepath.Join(libraryDir, rustParityLibraryName("pm")), 0700)
	pin := fmt.Sprintf("{\"abi_major\":1,\"libraries\":[{\"name\":\"pm\",\"version\":\"0.1.0\",\"sha256\":{\"%s/%s\":\"%x\"}}]}", runtime.GOOS, runtime.GOARCH, sha256.Sum256(data))
	if err := os.WriteFile(filepath.Join(root, "release-manifest.json"), []byte(pin), 0600); err != nil {
		t.Fatal(err)
	}
	return binary
}
