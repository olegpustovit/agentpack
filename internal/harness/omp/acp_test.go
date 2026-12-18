package omp

import (
	"strings"
	"testing"

	base "github.com/olegpustovit/agentpack/internal/harness"
)

func TestCodeModeKeepsOnlyToolsThatDoNotAct(t *testing.T) {
	if got := strings.Join(codeModeTools(base.LaunchContext{CodeMode: true, ReplaceSubagents: true}), ","); got != "todo,web_search" {
		t.Fatalf("tools = %s", got)
	}
	if got := strings.Join(codeModeTools(base.LaunchContext{CodeMode: true}), ","); got != "todo,web_search,task" {
		t.Fatalf("tools = %s", got)
	}
}
