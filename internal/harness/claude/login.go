package claude

import (
	"context"
	"crypto/sha256"
	"encoding/hex"
	"encoding/json"
	"errors"
	"os"
	"os/exec"
	"path/filepath"
	"regexp"
	"runtime"
	"strings"
	"time"

	base "github.com/olegpustovit/agentpack/internal/harness"
)

// LoginMethods are the ways the web UI signs Claude in.
var LoginMethods = []base.LoginMethod{{ID: "claudeai", Label: "Claude account"}, {ID: "console", Label: "Anthropic Console"}}

// Account reads `claude auth status --json`; it never reads the keychain itself.
func Account(ctx context.Context) base.Account {
	account, exe := base.ProbeAccount(base.Claude)
	if !account.Installed {
		return account
	}
	status, _, err := authStatusWithFallback(ctx, exe, macSyncedCredentialEnv())
	if err != nil {
		account.Error = err.Error()
		return account
	}
	account.SignedIn, account.Label = *status.LoggedIn, status.Email
	return account
}

type authStatus struct {
	LoggedIn *bool  `json:"loggedIn"`
	Email    string `json:"email"`
}

func authStatusWithFallback(ctx context.Context, exe string, fallback []string) (authStatus, []string, error) {
	probe := func(env []string) (authStatus, error) {
		result, err := base.RunProbe(ctx, base.ProbePlan{Executable: exe, Argv: []string{"auth", "status", "--json"}, Env: env, Timeout: 3 * time.Second, Categories: []string{"auth"}, WriteScope: "none"})
		var status authStatus
		if (result.ExitCode == 0 || result.ExitCode == 1) && json.Unmarshal([]byte(result.Stdout), &status) == nil && status.LoggedIn != nil {
			return status, nil
		}
		return status, errors.Join(err, errors.New("claude auth status printed no status"))
	}
	status, err := probe(nil)
	if err == nil && !*status.LoggedIn && fallback != nil {
		if synced, err := probe(fallback); err == nil && *synced.LoggedIn {
			return synced, fallback, nil
		}
	}
	return status, nil, err
}

func macSyncedCredentialEnv() []string {
	if entry := ShellEnv(); entry != nil {
		return append(os.Environ(), entry...)
	}
	return nil
}

// ShellEnv points Claude Code at the synced sign-in file on macOS, where Claude otherwise reads its
// default Keychain login first. Every other agent's processes get it, so a claude one of them runs
// from its shell uses the sign-in agentpack keeps renewed, not a Keychain login that may have lapsed.
func ShellEnv() []string {
	if runtime.GOOS != "darwin" {
		return nil
	}
	for _, key := range []string{"CLAUDE_CONFIG_DIR", "CLAUDE_SECURESTORAGE_CONFIG_DIR"} {
		if _, set := os.LookupEnv(key); set {
			return nil
		}
	}
	path := CredentialFile()
	info, err := os.Stat(path)
	if err != nil || !info.Mode().IsRegular() || info.Size() > 1<<20 {
		return nil
	}
	data, err := os.ReadFile(path)
	if err != nil || !ValidCredential(data) || time.Until(Freshness(data)) <= 0 {
		return nil
	}
	// The trailing /. selects a separate Keychain entry while resolving to the same credential file.
	dir := filepath.Dir(path) + "/."
	clearStaleSyncedKeychain(dir, info.ModTime())
	return []string{"CLAUDE_SECURESTORAGE_CONFIG_DIR=" + dir}
}

// clearStaleSyncedKeychain deletes the Keychain entry Claude Code keeps for dir when it is older than
// the synced credential file. Claude reads that entry before the file, so once a Claude process
// wrote it (a failed refresh writes a cleared sign-in) it hid every later renewal of the file and
// every chat started with this fallback was signed out. Only the item's attributes are read, never
// its secret, so macOS shows no password prompt.
func clearStaleSyncedKeychain(dir string, fileModified time.Time) {
	service := keychainService(dir)
	if modified, ok := keychainItemModified(service); ok && modified.Before(fileModified.Truncate(time.Second)) {
		_ = deleteKeychainItem(service)
	}
}

// keychainService is Claude Code's Keychain service name for CLAUDE_SECURESTORAGE_CONFIG_DIR=dir
// (checked against 2.1.336: the first 8 hex digits of the SHA-256 of the value as given).
func keychainService(dir string) string {
	sum := sha256.Sum256([]byte(dir))
	return "Claude Code-credentials-" + hex.EncodeToString(sum[:])[:8]
}

var keychainModified = regexp.MustCompile(`"mdat"<timedate>=0x[0-9A-F]+\s+"(\d{14})Z`)

var keychainItemModified = func(service string) (time.Time, bool) {
	out, err := exec.Command("/usr/bin/security", "find-generic-password", "-s", service).Output()
	if err != nil {
		return time.Time{}, false
	}
	return parseKeychainModified(out)
}

func parseKeychainModified(out []byte) (time.Time, bool) {
	match := keychainModified.FindSubmatch(out)
	if match == nil {
		return time.Time{}, false
	}
	modified, err := time.Parse("20060102150405", string(match[1]))
	return modified, err == nil
}

var deleteKeychainItem = func(service string) error {
	return exec.Command("/usr/bin/security", "delete-generic-password", "-s", service).Run()
}

// Logout runs `claude auth logout`.
func Logout(ctx context.Context) error {
	exe, err := base.Claude.Resolve()
	if err != nil {
		return err
	}
	return base.RunLogout(ctx, exe, "auth", "logout")
}

// Login runs `claude auth login`. With BROWSER=true it opens nothing and prints the link; the page
// it leads to shows a code, which the person pastes back.
func Login(method string) (base.LoginFlow, error) {
	exe, err := base.Claude.Resolve()
	if err != nil {
		return base.LoginFlow{}, err
	}
	plan := nativePlan(2, method)
	if len(plan) != 4 {
		flag := "--claudeai"
		if method == "console" {
			flag = "--console"
		}
		plan = []string{"auth", "login", flag, "code"}
	}
	command := exec.Command(exe, plan[:3]...)
	command.Env = append(os.Environ(), "BROWSER=true")
	return base.LoginFlow{Command: command, Input: plan[3]}, nil
}

// CredentialFile is Claude Code's sign-in file. On macOS Claude prefers the keychain and reads this
// file when the keychain holds none, so a sign-in copied from another machine works there too.
func CredentialFile() string {
	path, _ := base.HomeFile(".claude/.credentials.json")
	return path
}

// ValidCredential requires a Claude account token; an expired one stays valid because it can be
// renewed. A Console sign-in (checked in the 2.1.330 bundle) writes this same claudeAiOauth key only
// when its grant carries user:inference; otherwise it keeps its API key as primaryApiKey in
// ~/.claude.json (the keychain on macOS), which is not shared.
func ValidCredential(data []byte) bool { return credentialOAuth(data).AccessToken != "" }

// Freshness is when the access token expires, zero when the file does not say.
func Freshness(data []byte) time.Time {
	if expires := credentialOAuth(data).ExpiresAt; expires > 0 {
		return time.UnixMilli(int64(expires))
	}
	return time.Time{}
}

type oauthCredential struct {
	AccessToken string  `json:"accessToken"`
	ExpiresAt   float64 `json:"expiresAt"`
}

func credentialOAuth(data []byte) oauthCredential {
	var file struct {
		OAuth oauthCredential `json:"claudeAiOauth"`
	}
	if json.Unmarshal(data, &file) != nil {
		return oauthCredential{}
	}
	return file.OAuth
}

// Claude Code's own OAuth client (from its bundle); tests point tokenURL at a fake.
var tokenURL = "https://platform.claude.com/v1/oauth/token"

const oauthClientID = "9d1c250a-e61b-44d9-88ed-5944d1962f5e"

// Claude Code renews five minutes before expiry. Renewing an hour ahead lets one machine renew for
// all of them, so no two machines ever spend the same rotating refresh token. A renewal revokes the
// old access token at once: chats elsewhere fail until the new file replicates, then continue.
const refreshAhead = time.Hour

// RefreshCredential renews the sign-in in CredentialFile's contents once it has been due for late,
// and returns nil before (or when the file holds no Claude account sign-in).
func RefreshCredential(ctx context.Context, data []byte, late time.Duration) ([]byte, error) {
	var file map[string]any
	if err := json.Unmarshal(data, &file); err != nil {
		return nil, err
	}
	oauth, _ := file["claudeAiOauth"].(map[string]any)
	refresh, _ := oauth["refreshToken"].(string)
	expires, _ := oauth["expiresAt"].(float64)
	if refresh == "" || time.Until(time.UnixMilli(int64(expires))) > refreshAhead-late {
		return nil, nil
	}
	var scopes []string
	if list, ok := oauth["scopes"].([]any); ok {
		for _, scope := range list {
			if text, ok := scope.(string); ok {
				scopes = append(scopes, text)
			}
		}
	}
	var reply struct {
		AccessToken  string `json:"access_token"`
		RefreshToken string `json:"refresh_token"`
		ExpiresIn    int64  `json:"expires_in"`
		Scope        string `json:"scope"`
	}
	if err := base.RefreshToken(ctx, tokenURL, map[string]string{"refresh_token": refresh, "client_id": oauthClientID, "scope": strings.Join(scopes, " ")}, &reply); err != nil {
		return nil, err
	}
	if reply.AccessToken == "" || reply.ExpiresIn <= 0 {
		return nil, errors.New("token refresh answered without a token")
	}
	oauth["accessToken"], oauth["expiresAt"] = reply.AccessToken, time.Now().Add(time.Duration(reply.ExpiresIn)*time.Second).UnixMilli()
	if reply.RefreshToken != "" {
		oauth["refreshToken"] = reply.RefreshToken
	}
	if reply.Scope != "" {
		oauth["scopes"] = strings.Fields(reply.Scope)
	}
	return json.Marshal(file)
}
