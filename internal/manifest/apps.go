package manifest

import (
	"encoding/json"
	"errors"
	"fmt"
	"net/url"
	"path/filepath"
	"regexp"
	"runtime"
	"strings"

	"github.com/pelletier/go-toml/v2"
)

type AppSpec struct {
	Run           string            `json:"run" toml:"run"`
	Prepare       []string          `json:"prepare,omitempty" toml:"prepare,omitempty"`
	PrepareInputs []string          `json:"prepare_inputs,omitempty" toml:"prepare_inputs,omitempty"`
	Cwd           string            `json:"cwd,omitempty" toml:"cwd,omitempty"`
	URLPath       string            `json:"url_path,omitempty" toml:"url_path,omitempty"`
	ReadyPath     string            `json:"ready_path,omitempty" toml:"ready_path,omitempty"`
	Port          uint16            `json:"port,omitempty" toml:"port,omitempty"`
	Env           map[string]string `json:"env,omitempty" toml:"env,omitempty"`
}

type AppEnv struct {
	Value    *string `json:"value,omitempty"`
	Secret   bool    `json:"secret,omitempty"`
	Optional bool    `json:"optional,omitempty"`
}

type AppConfig struct {
	Apps map[string]AppSpec `json:"apps"`
	Env  map[string]AppEnv  `json:"env"`
}

var appName = regexp.MustCompile("^[a-z0-9][a-z0-9-]{0,62}$")
var appEnvName = regexp.MustCompile("^[A-Za-z_][A-Za-z0-9_]{0,127}$")

func ValidAppName(name string) bool { return appName.MatchString(name) }

func ValidAppEnvName(name string) bool {
	upper := strings.ToUpper(name)
	switch upper {
	case "PORT", "PATH", "HOME", "SHELL", "COMSPEC", "PATHEXT", "SYSTEMROOT", "WINDIR", "USERPROFILE":
		return false
	}
	return appEnvName.MatchString(name) && !strings.HasPrefix(upper, "AGENTPACK_") && !strings.HasPrefix(upper, "LD_") && !strings.HasPrefix(upper, "DYLD_") && !strings.HasPrefix(upper, "GIT_")
}

func (c AppConfig) Validate() error {
	secrets := make(map[string]bool)
	for name, entry := range c.Env {
		if !ValidAppEnvName(name) || entry.Secret == (entry.Value != nil) || entry.Optional && !entry.Secret || entry.Value != nil && !validEnvValue(*entry.Value) {
			return errors.New("invalid project environment entry")
		}
		if entry.Secret {
			secrets[envKey(name)] = true
		}
	}
	for name, app := range c.Apps {
		if !ValidAppName(name) || !validAppCommand(app.Run) || len(app.Prepare) > 16 || len(app.PrepareInputs) > 64 || len(app.Env) > 64 || app.Port > 65526 {
			return errors.New("invalid app definition")
		}
		for _, command := range app.Prepare {
			if !validAppCommand(command) {
				return errors.New("invalid app prepare command")
			}
		}
		for _, path := range app.PrepareInputs {
			if path == "" || !validAppPath(path) {
				return errors.New("invalid app prepare input path")
			}
		}
		if !validAppPath(app.Cwd) || !validAppURLPath(app.URLPath) || !validAppURLPath(app.ReadyPath) {
			return errors.New("invalid app working directory or URL path")
		}
		for name, value := range app.Env {
			if !ValidAppEnvName(name) || !validEnvValue(value) || secrets[envKey(name)] {
				return errors.New("invalid app environment override")
			}
		}
	}
	return nil
}

func envKey(name string) string {
	if runtime.GOOS == "windows" {
		return strings.ToUpper(name)
	}
	return name
}

func validAppCommand(command string) bool {
	return len(command) <= 8192 && strings.TrimSpace(command) != "" && !strings.ContainsRune(command, 0)
}

func validEnvValue(value string) bool { return len(value) <= 8192 && !strings.ContainsRune(value, 0) }

func validAppPath(path string) bool {
	return len(path) <= 1024 && !strings.ContainsAny(path, "\\:\x00") && (path == "" || filepath.IsLocal(path))
}

func validAppURLPath(path string) bool {
	if path == "" {
		return true
	}
	decoded, err := url.PathUnescape(path)
	if err != nil || len(path) > 1024 || !strings.HasPrefix(decoded, "/") || strings.HasPrefix(decoded, "//") || strings.ContainsAny(decoded, "?#\\%\x00\r\n\t") {
		return false
	}
	for _, segment := range strings.Split(decoded, "/") {
		if segment == "." || segment == ".." {
			return false
		}
	}
	return true
}

func decodeAppConfig(apps map[string]AppSpec, raw map[string]any) (AppConfig, error) {
	c := AppConfig{Apps: apps, Env: make(map[string]AppEnv, len(raw))}
	for name, v := range raw {
		switch value := v.(type) {
		case string:
			c.Env[name] = AppEnv{Value: &value}
		case map[string]any:
			secret, _ := value["secret"].(bool)
			optional, isBool := value["optional"].(bool)
			if !secret || len(value) > 1 && (len(value) != 2 || !isBool) {
				return AppConfig{}, errors.New("invalid Vault declaration in [env]")
			}
			c.Env[name] = AppEnv{Secret: true, Optional: optional}
		default:
			return AppConfig{}, errors.New("invalid entry in [env]")
		}
	}
	return c, c.Validate()
}

// EditAppConfig changes only app and environment expressions in a manifest.
func EditAppConfig(data []byte, config AppConfig) ([]byte, error) {
	if err := config.Validate(); err != nil {
		return nil, err
	}
	current, err := Parse(data)
	if err != nil {
		return nil, err
	}
	expressions, err := parseDocument(data)
	if err != nil {
		return nil, err
	}
	old, _ := json.Marshal(current.AppConfig)
	updated, _ := json.Marshal(config)
	if string(old) == string(updated) {
		return data, nil
	}
	env := make(map[string]any, len(config.Env))
	for name, entry := range config.Env {
		if entry.Secret {
			fields := map[string]bool{"secret": true}
			if entry.Optional {
				fields["optional"] = true
			}
			env[name] = fields
		} else {
			env[name] = *entry.Value
		}
	}
	replacement := make(map[string]any, 2)
	if len(env) != 0 {
		replacement["env"] = env
	}
	if len(config.Apps) != 0 {
		replacement["apps"] = config.Apps
	}
	encoded, err := toml.Marshal(replacement)
	if err != nil {
		return nil, fmt.Errorf("encode app configuration: %w", err)
	}
	for i := len(expressions) - 1; i >= 0; i-- {
		expression := expressions[i]
		path := joinPath(expression.table, expression.key)
		if len(path) > 0 && (path[0] == "apps" || path[0] == "env") {
			data = replaceBytes(data, expression.start, expression.end, nil)
		}
	}
	if len(encoded) != 0 {
		data = append(append(data, '\n'), encoded...)
	}
	return data, nil
}

func ReplaceAppConfig(root string, config AppConfig) error {
	return mutateDocument(root, func(data []byte) ([]byte, error) { return EditAppConfig(data, config) })
}
