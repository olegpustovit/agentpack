package cli

import (
	"context"
	"fmt"
	"net"
	"net/http"
	"strconv"
	"time"

	"github.com/olegpustovit/agentpack/internal/gateway"
	"github.com/olegpustovit/agentpack/internal/network"
)

// runDesktopGateway is the private interface used by the macOS app and its LaunchAgent.
func (runner Runner) runDesktopGateway(ctx context.Context, home, action string, args []string) (int, error) {
	if err := noArgs(args); err != nil {
		return 2, err
	}
	if action == "desktop-enable" {
		if err := gateway.SetGatewayEnabled(home, true); err != nil {
			return 1, err
		}
		return 0, nil
	}
	enabled, err := gateway.GatewayEnabled(home)
	if err != nil {
		return 1, err
	}
	if !enabled {
		return 3, gateway.ErrGatewayNotRunning
	}
	record, err := network.LoadNode(home)
	if err != nil {
		return 1, gateway.ErrGatewayNotRunning
	}
	// LoadNode checks the host. Require a numeric port before building the web view URL.
	_, port, _ := net.SplitHostPort(record.Address)
	number, err := strconv.ParseUint(port, 10, 16)
	if err != nil || number == 0 {
		return 1, gateway.ErrGatewayNotRunning
	}
	response, err := network.LocalRequest(ctx, network.WorkerRecord{Address: record.Address, Secret: record.Secret}, http.MethodGet, "/healthz", "", time.Second)
	if err != nil {
		return 1, gateway.ErrGatewayNotRunning
	}
	response.Body.Close()
	if response.StatusCode != http.StatusOK {
		return 1, gateway.ErrGatewayNotRunning
	}
	if _, err := fmt.Fprintln(runner.Stdout, "http://"+record.Address); err != nil {
		return 1, err
	}
	return 0, nil
}
