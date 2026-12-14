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
	"strings"
	"time"

	base "github.com/olegpustovit/agentpack/internal/harness"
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
	account, exe := base.ProbeAccount(base.OpenCode)
	if !account.Installed {
		return account
	}
	var providers []string
	switch nativeMajor() {
	case 2:
		result, err := base.RunProbe(ctx, base.ProbePlan{Executable: exe, Argv: []string{"auth", "list", "--format", "json"}, Timeout: 15 * time.Second, Categories: []string{"auth"}, WriteScope: "none"})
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
	if !slices.ContainsFunc(LoginMethods, func(provider base.LoginMethod) bool { return provider.ID == method }) {
		return base.LoginFlow{}, fmt.Errorf("choose a provider to sign OpenCode in to")
	}
	exe, err := base.OpenCode.Resolve()
	if err != nil {
		return base.LoginFlow{}, err
	}
	major := nativeMajor()
	version := "1"
	if major == 2 {
		version = "2"
	}
	arguments := nativePlan(2, version)
	if len(arguments) < 2 {
		arguments = []string{"auth", "login"}
		if major != 2 {
			arguments = append(arguments, "--provider")
		}
	}
	arguments = append(arguments, method)
	flow := base.LoginFlow{
		Command: exec.Command(exe, arguments...),
		// v1 asks "Login method", v2 "Select login method".
		Answers: []base.LoginAnswer{{Screen: "ogin method", Keys: "\r"}},
	}
	switch method {
	case "openai":
		flow.Input = "url"
	case "github-copilot":
		flow.Answers = append(flow.Answers, base.LoginAnswer{Screen: "GitHub deployment type", Keys: "\r"})
		flow.Code = deviceCode
	case "xai":
		flow.Code = deviceCode
	}
	return flow, nil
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
func Borrow(_ context.Context, tokens map[string]base.BorrowedToken) (bool, error) {
	borrowed := map[string]oauthEntry{}
	for _, provider := range []string{"openai", "xai"} {
		if token, ok := tokens[provider]; ok {
			entry := oauthEntry{Type: "oauth", Access: token.Access, Expires: token.Expires.UnixMilli()}
			if provider == "openai" {
				entry.AccountID = token.AccountID
			}
			borrowed[provider] = entry
		}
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
