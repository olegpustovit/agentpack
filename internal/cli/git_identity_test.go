package cli

import (
	"bytes"
	"encoding/json"
	"io"
	"maps"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"strings"
	"sync/atomic"
	"testing"

	"github.com/olegpustovit/agentpack/internal/network"
)

func TestGitBindingTarget(t *testing.T) {
	for _, test := range []struct {
		spec, scope, target string
	}{
		{"GIT.example/acme/*", "owner", "GIT.example/acme"},
		{"git.example/acme/api.git", "repo", "git.example/acme/api.git"},
		{"forge/acme/api", "repo", "forge/acme/api"},
		{"checkout", "folder", "checkout"},
		{"./team/project/src", "folder", "team/project/src"},
		{"../project/src", "folder", "../project/src"},
		{t.TempDir(), "folder", ""},
	} {
		want := test.target
		if test.scope == "folder" {
			if want == "" {
				want = test.spec
			}
			var err error
			want, err = filepath.Abs(want)
			if err != nil {
				t.Fatal(err)
			}
		}
		scope, target, err := gitBindingTarget(test.spec)
		if scope != test.scope || target != want || err != nil {
			t.Errorf("%q resolved to %s %q (%v), want %s %q", test.spec, scope, target, err, test.scope, want)
		}
	}
}

func TestGitIdentityCommands(t *testing.T) {
	home := t.TempDir()
	t.Setenv("AGENTPACK_HOME", home)
	keyFile := filepath.Join(home, "id_ed25519")
	const private = "test private key"
	if err := os.WriteFile(keyFile, []byte(private), 0600); err != nil {
		t.Fatal(err)
	}
	dir, err := filepath.Abs("my project")
	if err != nil {
		t.Fatal(err)
	}
	const (
		identities = "/api/git-identities"
		bindings   = "/api/git-identity-bindings/target"
		keyInfo    = `"key":{"fingerprint":"SHA256:fixture","public_key":"ssh-ed25519 fixture"}`
		identity   = `{"id":"id-work","label":"Work","name":"Work User","email":"work@example.com",` + keyInfo + `,"github":{"login":"work-user"}}`
	)
	type request struct {
		method, path, queryPath, response string
		body                              map[string]string
	}
	list := request{method: "GET", path: identities, response: `{"default":"id-work","identities":[` + identity + `]}`}
	addArgs := []string{"identity", "add", "Work", "--name", "Work User", "--email", "work@example.com"}
	addBody := func(key string) map[string]string {
		return map[string]string{"label": "Work", "name": "Work User", "email": "work@example.com", "key": key}
	}
	pasted := addBody("paste")
	pasted["private_key"] = private
	for _, test := range []struct {
		name, output, failure string
		args                  []string
		requests              []request
	}{
		{
			name: "list", args: []string{"identity", "list"},
			requests: []request{list},
			output:   "id-work\tWork\tWork User <work@example.com>\t(default)\tSHA256:fixture\tGitHub: work-user\n",
		},
		{
			name: "create", args: addArgs,
			requests: []request{{method: "POST", path: identities, response: identity, body: addBody("create")}},
			output:   "ssh-ed25519 fixture\n",
		},
		{
			name: "paste", args: append(addArgs, "--key", keyFile),
			requests: []request{{method: "POST", path: identities, response: identity, body: pasted}},
			output:   "ssh-ed25519 fixture\n",
		},
		{
			name: "no key", args: append(addArgs, "--no-key"),
			requests: []request{{method: "POST", path: identities, response: `{"id":"id-work"}`, body: addBody("none")}},
			output:   "id-work\n",
		},
		{
			name: "conflicting key flags", args: append(addArgs, "--key", keyFile, "--no-key"),
			failure: "none of the others can be",
		},
		{
			name: "required flags", args: []string{"identity", "add", "Work", "--name", "Work User"},
			failure: "required flag",
		},
		{
			name: "set default", args: []string{"identity", "default", "id-work"},
			requests: []request{{method: "PUT", path: identities + "/default", body: map[string]string{"id": "id-work"}}},
		},
		{
			name: "delete with yes", args: []string{"identity", "delete", "id-work", "--yes"},
			requests: []request{{method: "DELETE", path: identities + "/id-work"}},
		},
		{
			name: "refuse without tty", args: []string{"identity", "delete", "id-work"},
			failure: "requires --yes",
		},
		{
			name: "bind folder", args: []string{"bind", "my project", "id-work"},
			requests: []request{{method: "PUT", path: bindings, body: map[string]string{"scope": "folder", "target": dir, "identity": "id-work"}}},
		},
		{
			name: "unbind owner", args: []string{"unbind", "git.example/acme/*"},
			requests: []request{{method: "DELETE", path: bindings, body: map[string]string{"scope": "owner", "target": "git.example/acme"}}},
		},
		{
			name: "resolve owner", args: []string{"which", "my project"},
			requests: []request{
				{method: "GET", path: "/api/git-identity", queryPath: dir, response: `{"identity":"id-work","via":"owner","target":"git.example/acme"}`},
				list,
			},
			output: "Work <work@example.com> via From All acme repositories\n",
		},
		{
			name: "resolve machine", args: []string{"which"},
			requests: []request{{method: "GET", path: "/api/git-identity", response: `{"via":"machine"}`}},
			output:   "No identity: the machine's own git settings apply\n",
		},
		{
			name: "check bind arguments", args: []string{"bind", "git.example/acme/repo"},
			failure: "accepts 2 arg(s)",
		},
	} {
		t.Run(test.name, func(t *testing.T) {
			var calls atomic.Int32
			server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
				i := int(calls.Add(1)) - 1
				if i >= len(test.requests) {
					t.Errorf("unexpected request %s %s", r.Method, r.URL)
					http.Error(w, "unexpected request", http.StatusBadRequest)
					return
				}
				want := test.requests[i]
				if r.Method != want.method || r.URL.Path != want.path || r.Header.Get("Authorization") != "Bearer "+strings.Repeat("s", 64) {
					t.Errorf("got %s %s or wrong auth, want %s %s", r.Method, r.URL, want.method, want.path)
				}
				if want.queryPath != "" && r.URL.Query().Get("path") != want.queryPath {
					t.Errorf("query path = %q, want %q", r.URL.Query().Get("path"), want.queryPath)
				}
				if want.body != nil {
					var got map[string]string
					if err := json.NewDecoder(r.Body).Decode(&got); err != nil || !maps.Equal(got, want.body) {
						t.Errorf("unexpected request body %v (%v), want %v", got, err, want.body)
					}
				}
				_, _ = io.WriteString(w, want.response)
			}))
			defer server.Close()
			node := network.NodeRecord{Address: strings.TrimPrefix(server.URL, "http://"), Secret: strings.Repeat("s", 64)}
			data, err := json.Marshal(node)
			if err != nil {
				t.Fatal(err)
			}
			if err := os.MkdirAll(filepath.Join(home, "network"), 0700); err != nil {
				t.Fatal(err)
			}
			if err := os.WriteFile(filepath.Join(home, "network", "node.json"), data, 0600); err != nil {
				t.Fatal(err)
			}
			var out bytes.Buffer
			runner := Runner{Stdin: strings.NewReader(""), Stdout: &out, Stderr: io.Discard}
			code, err := runner.Execute(t.Context(), append([]string{"git"}, test.args...))
			if test.failure == "" {
				if code != 0 || err != nil {
					t.Fatalf("exit %d: %v", code, err)
				}
			} else if code == 0 || err == nil || !strings.Contains(err.Error(), test.failure) {
				t.Fatalf("exit %d: %v, want %q", code, err, test.failure)
			}
			if got := out.String(); got != test.output {
				t.Errorf("output %q, want %q", got, test.output)
			}
			if got := int(calls.Load()); got != len(test.requests) {
				t.Errorf("made %d requests, want %d", got, len(test.requests))
			}
		})
	}
}
