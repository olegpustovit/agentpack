package codex

import (
	"context"
	"encoding/json"
	"errors"
	"os"
	"os/exec"
	"path/filepath"
	"regexp"
	"strings"
	"time"

	base "github.com/olegpustovit/agentpack/internal/harness"
	"github.com/olegpustovit/agentpack/internal/native"
)

var deviceCode = regexp.MustCompile(`\b[A-Z0-9]{4,5}-[A-Z0-9]{4,6}\b`)

// LoginMethods are the ways the web UI signs Codex in.
var LoginMethods = []base.LoginMethod{{ID: "chatgpt", Label: "ChatGPT account"}}

// Account reads the credential staged homes share, falling back to `codex login status` for a
// login kept only in the OS keychain.
func Account(ctx context.Context) base.Account {
	return accountWithPlan(ctx, nativePlan)
}

func accountWithPlan(ctx context.Context, plan planCall) base.Account {
	account, exe := base.ProbeAccount(base.Codex)
	if !account.Installed {
		return account
	}
	var sources []string
	if native, ok := nativeHome(); ok {
		sources = append(sources, filepath.Join(native, "auth.json"))
	}
	if shared, err := sharedAuthPath(); err == nil {
		sources = append(sources, shared)
	}
	for _, path := range sources {
		if data, err := os.ReadFile(path); err == nil && ValidCredential(data) {
			account.SignedIn, account.Label = true, authEmail(data)
			return account
		}
	}
	args := plan(opLogin, "status")
	if len(args) != 2 {
		args = []string{"login", "status"}
	}
	result, err := base.RunProbe(ctx, base.ProbePlan{Executable: exe, Argv: args, Timeout: 15 * time.Second, Categories: []string{"auth"}, WriteScope: "none"})
	if err != nil {
		account.Error = err.Error()
		return account
	}
	account.SignedIn = result.ExitCode == 0
	return account
}

// authEmail reads the email claim of the ChatGPT ID token; the token itself is never kept.
func authEmail(data []byte) string {
	var auth struct {
		Tokens struct {
			IDToken string `json:"id_token"`
		} `json:"tokens"`
	}
	if json.Unmarshal(data, &auth) != nil {
		return ""
	}
	var claims struct {
		Email string `json:"email"`
	}
	base.JWTClaims(auth.Tokens.IDToken, &claims)
	return claims.Email
}

// Lend lends the ChatGPT sign-in to other agents as "openai"; an API key is not lent.
func Lend(data []byte) (string, native.BorrowedAgentToken, bool) {
	var auth struct {
		Tokens struct {
			AccessToken string `json:"access_token"`
			AccountID   string `json:"account_id"`
		} `json:"tokens"`
	}
	var claims struct {
		Exp     int64 `json:"exp"`
		Profile struct {
			Email string `json:"email"`
		} `json:"https://api.openai.com/profile"`
	}
	if json.Unmarshal(data, &auth) != nil || !base.JWTClaims(auth.Tokens.AccessToken, &claims) || claims.Exp == 0 {
		return "", native.BorrowedAgentToken{}, false
	}
	return "openai", native.BorrowedAgentToken{Access: auth.Tokens.AccessToken, Expires: time.Unix(claims.Exp, 0), AccountID: auth.Tokens.AccountID, Email: strings.ToLower(strings.TrimSpace(claims.Profile.Email))}, true
}

// Logout signs Codex out of every project, as `agentpack codex logout` does.
func Logout(context.Context) error { return logoutShared() }

// Login runs `codex login --device-auth` in an isolated home, so an abandoned attempt never
// touches the current credential; success installs the new one as the shared source.
func Login(string) (base.LoginFlow, error) {
	return loginWithPlan(nativePlan)
}

func loginWithPlan(plan planCall) (base.LoginFlow, error) {
	exe, err := base.Codex.Resolve()
	if err != nil {
		return base.LoginFlow{}, err
	}
	shared, err := sharedAuthPath()
	if err != nil {
		return base.LoginFlow{}, err
	}
	if err := os.MkdirAll(filepath.Dir(shared), 0o700); err != nil {
		return base.LoginFlow{}, err
	}
	home, err := os.MkdirTemp(filepath.Dir(shared), ".codex-login-")
	if err != nil {
		return base.LoginFlow{}, err
	}
	fields := plan(opLogin, "device")
	if len(fields) != 4 {
		args := plan(2)
		if len(args) != 2 {
			args = []string{"login", "--device-auth"}
		}
		fields = append(args, "CODEX_HOME=", "cli_auth_credentials_store = \"file\"\n")
	}
	if err := os.WriteFile(filepath.Join(home, "config.toml"), []byte(fields[3]), 0o600); err != nil {
		_ = os.RemoveAll(home)
		return base.LoginFlow{}, err
	}
	command := exec.Command(exe, fields[:2]...)
	command.Env = append(os.Environ(), fields[2]+home)
	return base.LoginFlow{
		Command: command,
		Code:    deviceCode,
		Finish: func() error {
			data, err := os.ReadFile(filepath.Join(home, "auth.json"))
			if err != nil || !ValidCredential(data) {
				return errors.New("Codex finished without saving a login")
			}
			_, err = persistLogin(data)
			return err
		},
		Cleanup: func() { _ = os.RemoveAll(home) },
	}, nil
}

// CredentialFile is ~/.codex/auth.json, which every staged Codex home links to once it exists. Shared
// sign-ins land there, so a plain `codex` started outside agentpack is signed in too.
func CredentialFile() string {
	native, ok := nativeHome()
	if !ok {
		return ""
	}
	return filepath.Join(native, "auth.json")
}
