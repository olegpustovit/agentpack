package projectartifacts

import (
	"errors"
	"io"
	"net/http"
	"strings"
	"testing"
)

func TestSavedPackagePeerGateRefusesOnlyAnsweringOldPeers(t *testing.T) {
	answer := func(status int, body string) *http.Response {
		return &http.Response{StatusCode: status, Body: io.NopCloser(strings.NewReader(body))}
	}
	for _, c := range []struct {
		name     string
		response *http.Response
		err      error
		refuses  bool
	}{
		{"unreachable", nil, errors.New("dial tcp: i/o timeout"), false},
		{"capable", answer(200, `{"saved_packages":true}`), nil, false},
		{"old peer", answer(200, `{"node":{"id":"n"}}`), nil, true},
		{"error answer", answer(500, `{}`), nil, true},
	} {
		if got := refusesSavedPackages(c.response, c.err); got != c.refuses {
			t.Errorf("%s: refuses = %v, want %v", c.name, got, c.refuses)
		}
	}
}
