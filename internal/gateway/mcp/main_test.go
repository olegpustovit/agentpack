package mcp

import (
	"flag"
	"testing"

	"github.com/olegpustovit/agentpack/internal/paths"
)

// setup runs once after flags are parsed; build-tagged test files replace it.
var setup = func() (cleanup func()) { return func() {} }

// TestMain keeps the developer's real agent sign-ins out of reach of every test here.
func TestMain(m *testing.M) {
	flag.Parse()
	paths.RunIsolated(isolatedTests{m})
}

type isolatedTests struct{ *testing.M }

func (tests isolatedTests) Run() int {
	defer setup()()
	return tests.M.Run()
}
