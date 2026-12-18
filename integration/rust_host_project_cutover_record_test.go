package integration

import (
	"encoding/json"
	"net/url"
	"strconv"
	"strings"
	"testing"
)

type projectCutoverStep struct {
	Method string            `json:"method"`
	Path   string            `json:"path"`
	Input  string            `json:"input,omitempty"`
	Status int               `json:"status"`
	Body   json.RawMessage   `json:"body"`
	Fields []string          `json:"fields,omitempty"`
	Binds  map[string]string `json:"binds,omitempty"`
}

type projectCutoverRecorder struct {
	names []string
	steps []projectCutoverStep
}

func newProjectCutoverRecorder(t *testing.T, root string) *projectCutoverRecorder {
	t.Helper()
	if goParityFixtureDir(t) == "" {
		return nil
	}
	r := &projectCutoverRecorder{names: []string{url.QueryEscape(root), "$ROOT", root, "$ROOT"}}
	t.Cleanup(func() { recordGoParity(t, "http.json", r.steps) })
	return r
}

func (r *projectCutoverRecorder) observe(t *testing.T, method, path, input string, res projectParityResponse, binds map[string]string, fields ...string) {
	t.Helper()
	if r == nil {
		return
	}
	valueAt := func(field string) any {
		value := res.body
		if field == "" {
			return value
		}
		for _, key := range strings.Split(field, ".") {
			switch object := value.(type) {
			case map[string]any:
				value = object[key]
			case []any:
				i, err := strconv.Atoi(key)
				if err != nil || i < 0 || i >= len(object) {
					t.Fatalf("bad recording field %q", field)
				}
				value = object[i]
			default:
				t.Fatalf("bad recording field %q", field)
			}
		}
		return value
	}
	request := strings.NewReplacer(r.names...)
	for field, symbol := range binds {
		value, ok := valueAt(field).(string)
		if !ok || value == "" {
			t.Fatalf("%s %s: missing recording binding %s", method, path, field)
		}
		r.names = append(r.names, value, symbol)
	}
	var body any
	if len(fields) > 0 {
		projection := make(map[string]any, len(fields))
		for _, field := range fields {
			projection[field] = valueAt(field)
		}
		body = projection
	}
	data, err := json.Marshal(body)
	if err != nil {
		t.Fatal(err)
	}
	r.steps = append(r.steps, projectCutoverStep{
		Method: method, Path: request.Replace(path), Input: request.Replace(input), Status: res.code,
		Body: json.RawMessage(strings.NewReplacer(r.names...).Replace(string(data))), Fields: fields, Binds: binds,
	})
}
