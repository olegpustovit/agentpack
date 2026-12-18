package integration

import (
	"encoding/json"
	"fmt"
	"net/url"
	"path/filepath"
	"strings"
	"testing"
)

type credentialExchange struct {
	Method   string         `json:"method"`
	Path     string         `json:"path"`
	Cookie   string         `json:"cookie,omitempty"`
	Local    bool           `json:"local,omitempty"`
	Input    string         `json:"input,omitempty"`
	Status   int            `json:"status"`
	Produces string         `json:"produces,omitempty"`
	Fields   map[string]any `json:"fields,omitempty"`
	Contains string         `json:"contains,omitempty"`
}

type credentialLaneRecorder struct {
	substitutions []string
	steps         []credentialExchange
	id            int
}

func credentialLane(home, remote string) *credentialLaneRecorder {
	r := &credentialLaneRecorder{substitutions: []string{url.QueryEscape(home), "$HOME_QUERY", home, "$HOME"}}
	if resolved, err := filepath.EvalSymlinks(home); err == nil && resolved != home {
		r.substitutions = append(r.substitutions, url.QueryEscape(resolved), "$HOME_QUERY", resolved, "$HOME")
	}
	if remote != "" {
		r.substitutions = append(r.substitutions, remote, "$OAUTH")
	}
	return r
}

func (r *credentialLaneRecorder) observe(t *testing.T, method, path, cookie string, local bool, input any, status int, body []byte) {
	t.Helper()
	step := credentialExchange{Method: method, Path: path, Cookie: cookie, Local: local, Status: status}
	var fields map[string]any
	_ = json.Unmarshal(body, &fields)
	if strings.HasPrefix(path, "/api/mcp/logins/") && method == "GET" && fields["status"] == "pending" {
		return
	}
	if method == "POST" && (path == "/api/git-identities" || path == "/api/mcp/credentials" || path == "/api/mcp/logins") {
		id, _ := fields["id"].(string)
		if identity, ok := fields["identity"].(map[string]any); ok && id == "" {
			id, _ = identity["id"].(string)
		}
		if path == "/api/mcp/logins" {
			id, _ = fields["login"].(string)
		}
		if id != "" {
			r.id++
			step.Produces = fmt.Sprintf("$ID_%d", r.id)
			r.substitutions = append(r.substitutions, id, step.Produces)
		}
		if raw, _ := fields["authorize_url"].(string); path == "/api/mcp/logins" && raw != "" {
			if parsed, err := url.Parse(raw); err == nil && parsed.Query().Get("state") != "" {
				r.substitutions = append(r.substitutions, parsed.Query().Get("state"), "$OAUTH_STATE")
			}
		}
	}
	normalize := strings.NewReplacer(r.substitutions...)
	step.Path = normalize.Replace(path)
	if input != nil {
		data, err := json.Marshal(input)
		if err != nil {
			t.Fatal(err)
		}
		step.Input = normalize.Replace(string(data))
	}
	switch {
	case strings.HasPrefix(path, "/api/git-identity?"):
		target, _ := fields["target"].(string)
		step.Fields = map[string]any{"identity": normalize.Replace(fmt.Sprint(fields["identity"])), "via": fields["via"],
			"target": normalize.Replace(target)}
	case path == "/api/git-identities" && method == "GET" && r.id > 0,
		path == "/api/sessions/sess-cred-1/git-identity":
		step.Contains = "$ID_1"
	case path == "/api/sessions/sess-cred-1/agent-env?git=1":
		step.Contains = "GIT_AUTHOR_EMAIL"
	case strings.HasSuffix(path, "/secret") && status == 200:
		step.Contains = "hdr-secret-123"
	case path == "/api/sessions/sess-cred-1/agent-env" && status == 200:
		step.Contains = "super-secret-env-val"
	case strings.HasPrefix(path, "/api/mcp/logins/") && method == "GET":
		step.Fields = map[string]any{"status": fields["status"]}
	}
	r.steps = append(r.steps, step)
}
