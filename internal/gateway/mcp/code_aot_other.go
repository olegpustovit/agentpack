//go:build (!linux && !darwin && !windows) || (!amd64 && !arm64)

package mcp

import (
	"context"

	"github.com/olegpustovit/agentpack/third_party/qjs"
)

func nativeCodeGuest(context.Context) func(qjs.Option) (*qjs.Guest, error) { return nil }
