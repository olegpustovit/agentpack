package host_test

import (
	"bufio"
	"io"
	"mime"
	"mime/multipart"
	"net/http"
	"net/http/httptest"
	"os"
	"os/exec"
	"path/filepath"
	"reflect"
	"strings"
	"testing"
	"time"

	"github.com/olegpustovit/agentpack/internal/gateway"
)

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
		got := requestAsset(t, client, rustURL, test.method, test.path, test.header)
		if !reflect.DeepEqual(got, want) {
			t.Errorf("%s %s %v\nRust: %+v\nGo:   %+v", test.method, test.path, test.header, got, want)
		}
	}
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
