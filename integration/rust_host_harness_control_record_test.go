package integration

import (
	"encoding/json"
	"fmt"
	"strings"
	"testing"
)

type harnessControl struct {
	Method   string            `json:"method,omitempty"`
	Path     string            `json:"path,omitempty"`
	Input    string            `json:"input,omitempty"`
	Status   int               `json:"status,omitempty"`
	Event    string            `json:"event,omitempty"`
	Fields   map[string]any    `json:"fields,omitempty"`
	Produces map[string]string `json:"produces,omitempty"`
}

type harnessControlRecorder struct {
	steps []harnessControl
	names []string
}

func recordHarnessControls(t *testing.T, label string) *harnessControlRecorder {
	t.Helper()
	if label == "" || goParityFixtureDir(t) == "" {
		return nil
	}
	r := &harnessControlRecorder{}
	t.Cleanup(func() { recordGoParity(t, label+".json", r.steps) })
	return r
}

func (r *harnessControlRecorder) append(t *testing.T, step harnessControl, payload map[string]any, names, fields []string) {
	t.Helper()
	if r == nil {
		return
	}
	for _, key := range names {
		value, _ := payload[key].(string)
		if value == "" {
			continue
		}
		name := fmt.Sprintf("$CONTROL_%d", len(r.names)/2+1)
		r.names = append(r.names, value, name)
		if step.Produces == nil {
			step.Produces = make(map[string]string)
		}
		step.Produces[key] = name
	}
	normalize := strings.NewReplacer(r.names...)
	step.Path = normalize.Replace(step.Path)
	step.Input = normalize.Replace(step.Input)
	step.Fields = make(map[string]any)
	for _, key := range fields {
		if value, ok := payload[key]; ok {
			step.Fields[key] = value
		}
	}
	r.steps = append(r.steps, step)
}

func (r *harnessControlRecorder) http(t *testing.T, method, path, input string, status int, body []byte) {
	t.Helper()
	if r == nil {
		return
	}
	var payload map[string]any
	_ = json.Unmarshal(body, &payload)
	var names []string
	if input == `{"text":"steer me"}` || input == `{"text":"queue me"}` {
		names = []string{"queued"}
	}
	r.append(t, harnessControl{Method: method, Path: path, Input: input, Status: status}, payload, names, []string{"reverted", "deferred"})
}

func (r *harnessControlRecorder) event(t *testing.T, kind string, payload map[string]any) {
	t.Helper()
	var names, fields []string
	switch kind {
	case "permission_request":
		names = []string{"requestId"}
	case "elicitation":
		names = []string{"elicitationId"}
	case "turn_end":
		fields = []string{"stopReason"}
	case "notice":
		fields = []string{"description", "code", "harness", "title"}
	case "goal_update":
		fields = []string{"engine", "state", "last_reason"}
	case "prompt":
		fields = []string{"text", "steered"}
	case "agent_configuration":
		if options, _ := payload["configOptions"].([]any); len(options) > 0 {
			if model, _ := options[0].(map[string]any); model["currentValue"] == "one" {
				payload = map[string]any{"model": "one"}
				fields = []string{"model"}
			}
		}
	}
	r.append(t, harnessControl{Event: kind}, payload, names, fields)
}
