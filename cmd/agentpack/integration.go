//go:build agentpack_integration

package main

import (
	"context"
	"net"
	"os"

	"github.com/olegpustovit/agentpack/internal/gateway/mesh"
)

// A gateway started by the compiled CLI must never pair with the developer's tailnet during tests.
func init() {
	mesh.Tailscale.OmitAuth = true
	mesh.Tailscale.Dial = func(context.Context, string, string) (net.Conn, error) {
		return nil, os.ErrNotExist
	}
}
