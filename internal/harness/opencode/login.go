package opencode

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io/fs"
	"os"
	"os/exec"
	"path/filepath"
	"regexp"
	"slices"
	"sort"
	"strconv"
	"strings"
	"time"

	base "github.com/olegpustovit/agentpack/internal/harness"
	"github.com/olegpustovit/agentpack/internal/native"
	"github.com/olegpustovit/agentpack/internal/paths"
)

// LoginMethods are the subscriptions OpenCode signs in to with a browser link. The first login
// method each offers is its browser sign-in, so the method menu is answered with Enter.
var LoginMethods = []base.LoginMethod{
	{ID: "openai", Label: "ChatGPT Plus/Pro"},
	{ID: "github-copilot", Label: "GitHub Copilot"},
	{ID: "xai", Label: "Grok (xAI)"},
}

var deviceCode = regexp.MustCompile(`\b[A-Z0-9]{4}-[A-Z0-9]{4}\b`)

// Account lists the providers OpenCode holds credentials for: v2 reports them as JSON, v1 keeps
// them as the keys of its auth.json.
func Account(ctx context.Context) base.Account {
	return accountWithPlan(ctx, nativePlan)
}

func accountWithPlan(ctx context.Context, plan planCall) base.Account {
	account, exe := base.ProbeAccount(base.OpenCode)
	if !account.Installed {
		return account
	}
	var providers []string
	switch nativeMajor() {
	case 2:
		probe := base.ProbePlan{Executable: exe, Argv: []string{"auth", "list", "--format", "json"}, Timeout: 15 * time.Second, Categories: []string{"auth"}, WriteScope: "none"}
		if fields := plan(opAccount); len(fields) == 5 {
			if timeout, err := time.ParseDuration(fields[0]); err == nil && timeout > 0 {
				probe.Timeout, probe.Argv = timeout, fields[1:]
			}
		}
		result, err := base.RunProbe(ctx, probe)
		if err != nil {
			account.Error = err.Error()
			return account
		}
		var listed []struct {
			ID string `json:"id"`
		}
		if json.Unmarshal([]byte(result.Stdout), &listed) != nil {
			account.Error = "opencode auth list printed no list"
			return account
		}
		for _, integration := range listed {
			providers = append(providers, integration.ID)
		}
	default:
		data, err := os.ReadFile(CredentialFile())
		var stored map[string]json.RawMessage
		if err == nil && json.Unmarshal(data, &stored) == nil {
			for id := range stored {
				providers = append(providers, id)
			}
			sort.Strings(providers)
		}
	}
	account.SignedIn, account.Label = len(providers) > 0, strings.Join(providers, ", ")
	return account
}

// CredentialFile is OpenCode's provider sign-ins, shared with other machines by the gateway.
func CredentialFile() string {
	data := os.Getenv("XDG_DATA_HOME")
	if data == "" {
		home, _ := os.UserHomeDir()
		data = filepath.Join(home, ".local", "share")
	}
	return filepath.Join(data, "opencode", "auth.json")
}

// Login runs `opencode auth login` for one provider. OpenAI redirects to localhost, so the landed-on
// address is pasted (and replayed on the machine); Copilot and xAI (SuperGrok) are device codes.
// Anthropic is absent: OpenCode 1.19 takes only an API key for it.
func Login(method string) (base.LoginFlow, error) {
	return loginWithPlan(method, nativePlan)
}

func loginWithPlan(method string, plan planCall) (base.LoginFlow, error) {
	if !slices.ContainsFunc(LoginMethods, func(provider base.LoginMethod) bool { return provider.ID == method }) {
		return base.LoginFlow{}, fmt.Errorf("choose a provider to sign OpenCode in to")
	}
	exe, err := base.OpenCode.Resolve()
	if err != nil {
		return base.LoginFlow{}, err
	}
	fields := loginPolicy(nativeMajor(), method, plan)
	flow := base.LoginFlow{
		Command: exec.Command(exe, append(fields[3:], method)...),
		Answers: []base.LoginAnswer{{Screen: fields[1], Keys: "\r"}},
	}
	if fields[2] != "" {
		flow.Answers = append(flow.Answers, base.LoginAnswer{Screen: fields[2], Keys: "\r"})
	}
	if fields[0] == "url" {
		flow.Input = "url"
	} else {
		flow.Code = deviceCode
	}
	return flow, nil
}

func loginPolicy(major int, method string, plan planCall) []string {
	if fields := plan(opLogin, strconv.Itoa(major), method); len(fields) >= 5 {
		return fields
	}
	version := "1"
	if major == 2 {
		version = "2"
	}
	arguments := plan(2, version)
	if len(arguments) < 2 {
		arguments = []string{"auth", "login"}
		if major != 2 {
			arguments = append(arguments, "--provider")
		}
	}
	// v1 asks "Login method", v2 "Select login method".
	fields := []string{"device", "ogin method", ""}
	switch method {
	case "openai":
		fields[0] = "url"
	case "github-copilot":
		fields[2] = "GitHub deployment type"
	}
	return append(fields, arguments...)
}

// oauthEntry is one OAuth provider in OpenCode's auth.json.
type oauthEntry struct {
	Type      string `json:"type"`
	Refresh   string `json:"refresh"`
	Access    string `json:"access"`
	Expires   int64  `json:"expires"`
	AccountID string `json:"accountId,omitempty"`
}

// Borrow signs OpenCode in to OpenAI and xAI with the access tokens other agents lend, with an
// empty refresh token (OpenCode 1.19 uses it as is until it expires). A provider's own unexpired
// sign-in or API key is kept.
func Borrow(_ context.Context, loans native.AgentCredentialLoans) (bool, error) {
	borrowed := map[string]oauthEntry{}
	for _, provider := range []string{"openai", "xai"} {
		loans.Deliver(provider, func(token native.BorrowedAgentToken) {
			entry := oauthEntry{Type: "oauth", Access: token.Access, Expires: token.Expires.UnixMilli()}
			if provider == "openai" {
				entry.AccountID = token.AccountID
			}
			borrowed[provider] = entry
		})
	}
	if len(borrowed) == 0 {
		return false, nil
	}
	path := CredentialFile()
	stored := map[string]json.RawMessage{}
	data, err := os.ReadFile(path)
	if err != nil && !errors.Is(err, fs.ErrNotExist) {
		return false, err
	}
	if err == nil {
		if err := json.Unmarshal(data, &stored); err != nil {
			return false, fmt.Errorf("read OpenCode sign-ins: %w", err)
		}
	}
	changed := false
	for provider, entry := range borrowed {
		if raw, ok := stored[provider]; ok {
			var current oauthEntry
			if json.Unmarshal(raw, &current) != nil || current == entry {
				continue
			}
			if current.Type != "oauth" || (current.Refresh != "" && current.Expires > time.Now().UnixMilli()) {
				continue
			}
		}
		stored[provider], _ = json.Marshal(entry)
		changed = true
	}
	if !changed {
		return false, nil
	}
	data, err = json.MarshalIndent(stored, "", "  ")
	if err == nil {
		err = paths.EnsurePrivateDirectory(filepath.Dir(path))
	}
	if err == nil {
		err = paths.WriteAtomic(path, data, 0o600)
	}
	return err == nil, err
}
