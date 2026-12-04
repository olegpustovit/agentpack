package cli

import (
	"encoding/json"
	"io"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/olegpustovit/agentpack/internal/gateway"
	"github.com/olegpustovit/agentpack/internal/network"
)

func TestDesktopGatewayCommands(t *testing.T) {
	home := t.TempDir()
	t.Setenv("AGENTPACK_HOME", home)
	var output strings.Builder
	runner := Runner{Stdin: strings.NewReader(""), Stdout: &output, Stderr: io.Discard}
	check := func(action string, code int, want string) {
		t.Helper()
		output.Reset()
		got, err := runner.Execute(t.Context(), []string{"gateway", action})
		if got != code || (err == nil) != (code == 0) || output.String() != want {
			t.Fatalf("%s: exit %d, error %v, output %q; want exit %d and output %q", action, got, err, output.String(), code, want)
		}
	}
	if err := gateway.SetGatewayEnabled(home, false); err != nil {
		t.Fatal(err)
	}
	check("desktop-url", 3, "")
	check("desktop-enable", 0, "")
	check("desktop-url", 1, "")

	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.URL.Path != "/healthz" {
			http.NotFound(w, r)
			return
		}
		io.WriteString(w, "{\"ok\":true}")
	}))
	defer server.Close()
	writeRecord := func(address string) {
		t.Helper()
		record, err := json.Marshal(network.NodeRecord{Address: address, Secret: strings.Repeat("a", 64)})
		if err != nil {
			t.Fatal(err)
		}
		if err := os.WriteFile(filepath.Join(home, "network", "node.json"), record, 0600); err != nil {
			t.Fatal(err)
		}
	}
	writeRecord("127.0.0.1:http")
	check("desktop-url", 1, "")
	writeRecord(strings.TrimPrefix(server.URL, "http://"))
	check("desktop-url", 0, server.URL+"\n")
	server.Close()
	check("desktop-url", 1, "")
}

func TestMacBundleUpdateUsesDMG(t *testing.T) {
	for _, tc := range []struct {
		path string
		want bool
	}{
		{"/Applications/Agentpack.app/Contents/MacOS/ap", true},
		{"/Users/a/.local/bin/ap", false},
		{"/Users/a/Contents/MacOS/ap", false},
	} {
		if got := inMacApp(filepath.FromSlash(tc.path)); got != tc.want {
			t.Errorf("inMacApp(%q) = %t, want %t", tc.path, got, tc.want)
		}
	}
}
