//go:build !darwin && (!linux || (!amd64 && !arm64))

package crew

import (
	"errors"
	"testing"
)

func TestCrewUnsupportedPlatform(t *testing.T) {
	if Supported("claude") {
		t.Fatal("crew enabled without operating-system isolation")
	}
	if _, err := Sandbox(); !errors.Is(err, errUnsupportedIsolation) {
		t.Fatalf("unsupported sandbox: %v", err)
	}
	if _, err := Isolate("", nil, "", "", "", "", ""); !errors.Is(err, errUnsupportedIsolation) {
		t.Fatalf("unsupported isolation: %v", err)
	}
}
