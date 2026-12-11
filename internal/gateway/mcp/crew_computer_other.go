//go:build !darwin && !linux

package mcp

import "github.com/modelcontextprotocol/go-sdk/mcp"

func addCrewComputerTools(_ *Server, _ *mcp.Server, _ *catalog, _ string) {}
