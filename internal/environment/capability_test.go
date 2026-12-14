package environment

import (
	base "github.com/olegpustovit/agentpack/internal/harness"
	"testing"
)

func TestExternalCapabilityMarksOverlayTargets(t *testing.T) {
	t.Parallel()
	status, _ := ExternalCapability(base.Cursor)
	if status != "workspace-write" {
		t.Fatalf("cursor status = %q", status)
	}
	status, _ = ExternalCapability(base.Claude)
	if status != "external" {
		t.Fatalf("claude status = %q", status)
	}
}
