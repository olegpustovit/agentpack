package grok

import (
	"context"
	"crypto/sha256"
	"encoding/json"
	"fmt"
	"os"
	"path/filepath"
	"strings"
	"time"

	"github.com/gofrs/flock"
	base "github.com/olegpustovit/agentpack/internal/harness"
	"github.com/olegpustovit/agentpack/internal/paths"
)

var credentialFiles = []string{"auth.json", "mcp_credentials.json"}

func lockSharedCredentials() (string, *flock.Flock, error) {
	shared, err := sharedCredentialsDir()
	if err != nil {
		return "", nil, err
	}
	if err := os.MkdirAll(shared, 0o700); err != nil {
		return "", nil, err
	}
	lock := flock.New(filepath.Join(shared, ".lock"), flock.SetPermissions(0o600))
	if err := lock.Lock(); err != nil {
		return "", nil, err
	}
	return shared, lock, nil
}

func loadSharedCredentials(home string) error {
	shared, lock, err := lockSharedCredentials()
	if err != nil {
		return err
	}
	defer lock.Unlock()
	return loadCredentials(home, shared)
}

func loadCredentials(home, shared string) error {
	for _, name := range credentialFiles {
		global := filepath.Join(shared, name)
		local := filepath.Join(home, name)
		marker := global + ".initialized"
		globalInfo, globalErr := os.Stat(global)
		if globalErr != nil && !os.IsNotExist(globalErr) {
			return globalErr
		}
		_, markerErr := os.Stat(marker)
		if markerErr != nil && !os.IsNotExist(markerErr) {
			return markerErr
		}
		if os.IsNotExist(globalErr) && os.IsNotExist(markerErr) {
			candidate, err := newestCredential(name, home)
			if err != nil {
				return err
			}
			if candidate != "" {
				if err := copyCredential(candidate, global); err != nil {
					return err
				}
				globalInfo, globalErr = os.Stat(global)
				if globalErr != nil {
					return globalErr
				}
			}
		}
		if globalErr == nil {
			localInfo, err := os.Stat(local)
			if err != nil && !os.IsNotExist(err) {
				return err
			}
			if err == nil && localInfo.Mode().IsRegular() && localInfo.ModTime().After(globalInfo.ModTime()) {
				if err := copyCredential(local, global); err != nil {
					return err
				}
			}
			if err := copyCredential(global, local); err != nil {
				return err
			}
		} else if !os.IsNotExist(markerErr) {
			if err := os.Remove(local); err != nil && !os.IsNotExist(err) {
				return err
			}
		}
	}
	return nil
}

// Grok rotates its refresh token when the access token expires, so a token refreshed in a throwaway
// home must be kept: the old one is already spent, and losing the new one signs the user out.
func keepRefreshedCredentials(home, shared string, loaded map[string][32]byte) error {
	for _, name := range credentialFiles {
		local, global := filepath.Join(home, name), filepath.Join(shared, name)
		data, err := os.ReadFile(local)
		if err != nil || !json.Valid(data) {
			continue
		}
		if sha256.Sum256(data) == loaded[name] {
			continue
		}
		if err := copyCredential(local, global); err != nil {
			return err
		}
	}
	return nil
}

func persistCredentials(home string) error {
	shared, lock, err := lockSharedCredentials()
	if err != nil {
		return err
	}
	defer lock.Unlock()
	for _, name := range credentialFiles {
		local, global := filepath.Join(home, name), filepath.Join(shared, name)
		localInfo, err := os.Stat(local)
		if err != nil && !os.IsNotExist(err) {
			return err
		}
		globalInfo, globalErr := os.Stat(global)
		if globalErr != nil && !os.IsNotExist(globalErr) {
			return globalErr
		}
		if err == nil && localInfo.Mode().IsRegular() {
			if os.IsNotExist(globalErr) || localInfo.ModTime().After(globalInfo.ModTime()) {
				if err := copyCredential(local, global); err != nil {
					return err
				}
			}
		} else if os.IsNotExist(err) {
			if err := os.Remove(global); err != nil && !os.IsNotExist(err) {
				return err
			}
		}
		if err := os.WriteFile(global+".initialized", nil, 0o600); err != nil {
			return err
		}
	}
	return nil
}

func newestCredential(name, home string) (string, error) {
	var latest string
	var latestInfo os.FileInfo
	consider := func(path string) error {
		info, err := os.Stat(path)
		if os.IsNotExist(err) {
			return nil
		}
		if err != nil {
			return err
		}
		if info.Mode().IsRegular() && (latestInfo == nil || info.ModTime().After(latestInfo.ModTime())) {
			latest, latestInfo = path, info
		}
		return nil
	}
	if err := consider(filepath.Join(home, name)); err != nil {
		return "", err
	}
	if native, ok := nativeHome(); ok {
		if err := consider(filepath.Join(native, name)); err != nil {
			return "", err
		}
	}
	if err := eachProjectHome(func(dir string) error { return consider(filepath.Join(dir, name)) }); err != nil {
		return "", err
	}
	return latest, nil
}

// eachProjectHome calls visit with every Grok home agentpack made: each mode's home and its generations.
func eachProjectHome(visit func(dir string) error) error {
	root, err := paths.UserAgentpackHome()
	if err != nil {
		return err
	}
	projects, err := os.ReadDir(filepath.Join(root, "projects"))
	if err != nil && !os.IsNotExist(err) {
		return err
	}
	for _, project := range projects {
		if !project.IsDir() {
			continue
		}
		homes := filepath.Join(root, "projects", project.Name(), homesDir)
		modes, err := os.ReadDir(homes)
		if err != nil && !os.IsNotExist(err) {
			return err
		}
		for _, mode := range modes {
			if !mode.IsDir() {
				continue
			}
			modeHome := filepath.Join(homes, mode.Name())
			if err := visit(modeHome); err != nil {
				return err
			}
			generations, err := os.ReadDir(modeHome)
			if err != nil {
				return err
			}
			for _, generation := range generations {
				if generation.IsDir() {
					if err := visit(filepath.Join(modeHome, generation.Name())); err != nil {
						return err
					}
				}
			}
		}
	}
	return nil
}

// Lend lends the Grok account sign-in to other agents as "xai"; an API key is not lent.
func Lend(data []byte) (string, base.BorrowedToken, bool) {
	var entries map[string]struct {
		Key       string    `json:"key"`
		ExpiresAt time.Time `json:"expires_at"`
		UserID    string    `json:"user_id"`
		Email     string    `json:"email"`
	}
	if json.Unmarshal(data, &entries) != nil {
		return "", base.BorrowedToken{}, false
	}
	var best base.BorrowedToken
	found := false
	for scope, entry := range entries {
		if !strings.HasPrefix(scope, "https://auth.x.ai::") || entry.Key == "" || entry.ExpiresAt.IsZero() {
			continue
		}
		if found && !entry.ExpiresAt.After(best.Expires) {
			continue
		}
		found = true
		best = base.BorrowedToken{Access: entry.Key, Expires: entry.ExpiresAt, AccountID: entry.UserID, Email: strings.ToLower(strings.TrimSpace(entry.Email))}
	}
	if !found {
		return "", base.BorrowedToken{}, false
	}
	return "xai", best, true
}

// Borrow borrows nothing: it hands a shared sign-in agentpack renewed to the Grok homes of running
// chats. Grok rotates its refresh token, so a home still holding the spent one would sign its chat
// out. Only a home whose token expires earlier than the shared one is replaced, and the copy keeps
// the shared file's time, so persistCredentials never copies it back.
func Borrow(context.Context, map[string]base.BorrowedToken) (bool, error) {
	shared, lock, err := lockSharedCredentials()
	if err != nil {
		return false, err
	}
	defer lock.Unlock()
	data, err := os.ReadFile(filepath.Join(shared, "auth.json"))
	if err != nil {
		return false, nil
	}
	newest := Freshness(data)
	wrote := false
	err = eachProjectHome(func(dir string) error {
		local := filepath.Join(dir, "auth.json")
		current, err := os.ReadFile(local)
		if err != nil || !Freshness(current).Before(newest) {
			return nil
		}
		wrote = true
		return copyCredential(filepath.Join(shared, "auth.json"), local)
	})
	return wrote, err
}

func copyCredential(source, destination string) error {
	info, err := os.Stat(source)
	if err != nil {
		return err
	}
	if !info.Mode().IsRegular() {
		return fmt.Errorf("credential source is not a file: %s", source)
	}
	data, err := os.ReadFile(source)
	if err != nil {
		return err
	}
	if err := os.MkdirAll(filepath.Dir(destination), 0o700); err != nil {
		return err
	}
	temporary, err := os.CreateTemp(filepath.Dir(destination), ".credential-*")
	if err != nil {
		return err
	}
	defer os.Remove(temporary.Name())
	if err := temporary.Chmod(0o600); err != nil {
		temporary.Close()
		return err
	}
	if _, err := temporary.Write(data); err != nil {
		temporary.Close()
		return err
	}
	if err := temporary.Close(); err != nil {
		return err
	}
	// Set the source timestamp before publishing; credential selection compares modification times.
	if err := os.Chtimes(temporary.Name(), info.ModTime(), info.ModTime()); err != nil {
		return err
	}
	return os.Rename(temporary.Name(), destination)
}

func sharedCredentialsDir() (string, error) {
	return paths.AgentpackHomePath("shared", "grok")
}
