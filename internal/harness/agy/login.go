package agy

import (
	"context"
	"encoding/json"
	"os"
	"os/exec"
	"time"

	base "github.com/olegpustovit/agentpack/internal/harness"
)

// LoginMethods are the ways the web UI signs Antigravity in.
var LoginMethods = []base.LoginMethod{{ID: "google", Label: "Google account"}}

var accountProbeArgs = []string{"-p", "/usage", "--output-format", "json"}

// Account asks agy for its usage report, which only a signed-in agy can give.
func Account(ctx context.Context) base.Account {
	return account(ctx, nativePlan, loginSpec{})
}

func account(ctx context.Context, plan planCall, login loginSpec) base.Account {
	account, exe := base.ProbeAccount(base.Agy)
	if !account.Installed {
		return account
	}
	if login.timeout == 0 {
		login = readLoginPlan(plan)
	}
	// A signed-out agy waits for a sign-in instead of answering, so no answer means signed out.
	result, err := base.RunProbe(ctx, base.ProbePlan{Executable: exe, Argv: login.probe, Timeout: login.timeout, Categories: []string{"auth"}, Network: "agy_service", WriteScope: "none"})
	if err != nil || result.TimedOut || result.ExitCode != 0 {
		return account
	}
	account.SignedIn = accountProbeSignedIn(result.Stdout, plan)
	return account
}

func accountProbeSignedIn(stdout string, plan planCall) bool {
	var report usageReport
	if json.Unmarshal([]byte(stdout), &report) != nil {
		return false
	}
	if signedIn, ok := nativeBool(plan(opAccountProbeStatus, report.Status)); ok {
		return signedIn
	}
	return report.Status == "SUCCESS"
}

var loginPlan = []string{"agentpack-agy-login-", "Select login method", "\r", "url"}

type loginSpec struct {
	screen  []string
	probe   []string
	timeout time.Duration
}

func readLoginPlan(plan planCall) loginSpec {
	if fields := plan(opLogin); len(fields) == 9 {
		if timeout, err := time.ParseDuration(fields[4]); err == nil && timeout > 0 {
			return loginSpec{screen: fields[:4], timeout: timeout, probe: fields[5:]}
		}
	}
	spec := loginSpec{screen: loginPlan, probe: accountProbeArgs, timeout: 12 * time.Second}
	if screen := plan(3); len(screen) == len(loginPlan) {
		spec.screen = screen
	}
	if probe := plan(opAccountProbeArgs); len(probe) == len(accountProbeArgs) {
		spec.probe = probe
	}
	return spec
}

// Login drives agy's own sign-in screen: agy has no login command, and its ACP sign-in refuses to
// run without a local browser. The screen offers Google sign-in first, prints the link, and takes
// the address the browser lands on (antigravity.google/oauth-callback?…) pasted back.
func Login(string) (base.LoginFlow, error) {
	return startLogin(nativePlan)
}

func startLogin(plan planCall) (base.LoginFlow, error) {
	spec := readLoginPlan(plan)
	exe, err := base.Agy.Resolve()
	if err != nil {
		return base.LoginFlow{}, err
	}
	// An empty folder, so the chat agy opens after sign-in sees no project.
	dir, err := os.MkdirTemp("", spec.screen[0])
	if err != nil {
		return base.LoginFlow{}, err
	}
	command := exec.Command(exe)
	command.Dir = dir
	return base.LoginFlow{
		Command: command,
		Answers: []base.LoginAnswer{{Screen: spec.screen[1], Keys: spec.screen[2]}},
		Input:   spec.screen[3],
		Verify:  func(ctx context.Context) bool { return account(ctx, plan, spec).SignedIn },
		Cleanup: func() { _ = os.RemoveAll(dir) },
	}, nil
}

// CredentialFile is agy's sign-in. On macOS agy prefers the keychain but reads this file when the
// keychain holds none, so a sign-in copied from another machine works there too.
func CredentialFile() string {
	path, _ := base.HomeFile(".gemini/antigravity-cli/antigravity-oauth-token")
	return path
}
