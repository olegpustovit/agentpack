package integration

import (
	"encoding/json"
	"fmt"
	"net/url"
	"strings"
	"testing"

	"github.com/olegpustovit/agentpack/internal/network"
)

type projectReplayStep struct {
	Method      string            `json:"method"`
	Path        string            `json:"path"`
	Input       string            `json:"input,omitempty"`
	Account     string            `json:"account"`
	Status      int               `json:"status"`
	Body        json.RawMessage   `json:"body"`
	Conditional bool              `json:"conditional,omitempty"`
	ETag        bool              `json:"etag,omitempty"`
	Binds       map[string]string `json:"binds,omitempty"`
}

type projectReadRecorder struct {
	next   int
	root   string
	names  []string
	phases map[string][]projectReplayStep
}

func newProjectReadRecorder(t *testing.T, root string) *projectReadRecorder {
	t.Helper()
	if goParityFixtureDir(t) == "" {
		return nil
	}
	r := &projectReadRecorder{root: root, phases: make(map[string][]projectReplayStep)}
	t.Cleanup(func() {
		for phase, steps := range r.phases {
			recordGoParity(t, phase+".json", steps)
		}
	})
	return r
}

func (r *projectReadRecorder) path(t *testing.T, path, variable string) {
	t.Helper()
	if r == nil {
		return
	}
	id, err := network.FolderIdentity(path)
	if err != nil {
		t.Fatal(err)
	}
	r.names = append(r.names, url.QueryEscape(path), variable, path, variable, fmt.Sprintf("%q", id), fmt.Sprintf("%q", variable+"_INODE"))
}

func (r *projectReadRecorder) observe(t *testing.T, method, path, input, account string, result projectParityResponse, conditional bool) {
	t.Helper()
	if r == nil {
		return
	}
	// Replace paths with longer prefixes before the common root.
	names := append(append([]string(nil), r.names...), url.QueryEscape(r.root), "$ROOT", r.root, "$ROOT")
	normalize := strings.NewReplacer(names...)
	if object, ok := result.body.(map[string]any); ok {
		clean := make(map[string]any, len(object))
		for key, value := range object {
			if key != "trace_id" {
				clean[key] = value
			}
		}
		result.body = clean
	}
	parts := strings.Split(t.Name(), "/")
	phase := "draft_crud"
	if len(parts) > 1 {
		phase = strings.ReplaceAll(parts[1], " ", "_")
	}
	if phase == "package_edits" && len(parts) > 3 {
		phase = parts[3]
	}
	bindings := make(map[string]string)
	bind := func(field, value string) {
		if value == "" {
			return
		}
		for i := 0; i < len(r.names); i += 2 {
			if r.names[i] == value {
				return
			}
		}
		r.next++
		symbol := fmt.Sprintf("$PACK_%03d", r.next)
		r.names = append(r.names, value, symbol)
		bindings[field] = symbol
	}
	if phase == "pack_moves" || phase == "app_only_pack" {
		if pack, ok := result.body.(map[string]any); ok {
			if inner, ok := pack["pack"].(map[string]any); ok {
				digest, _ := inner["preview_digest"].(string)
				bind("pack.preview_digest", digest)
				if heads, ok := inner["heads"].([]any); ok && len(heads) == 1 {
					head, _ := heads[0].(string)
					bind("pack.heads.0", head)
				}
			}
		}
	}
	bytes, err := json.Marshal(result.body)
	if err != nil {
		t.Fatal(err)
	}
	step := projectReplayStep{Binds: bindings, Method: method, Path: normalize.Replace(path), Input: normalize.Replace(input), Account: account, Status: result.code, Body: json.RawMessage(strings.NewReplacer(append(names, r.names...)...).Replace(string(bytes))), Conditional: conditional, ETag: result.etag != ""}
	r.phases[phase] = append(r.phases[phase], step)
}
