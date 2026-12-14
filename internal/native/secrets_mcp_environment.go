package native

import (
	"encoding/json"
	"errors"
	"fmt"
	"iter"
	"maps"
	"strings"
)

// MCPEnvironment keeps Vault values opaque until authorized process or wire delivery.
type MCPEnvironment struct{ values map[string]string }

func NewMCPEnvironment(values map[string]string) MCPEnvironment {
	return MCPEnvironment{values: values}
}
func (e MCPEnvironment) IsZero() bool                     { return len(e.values) == 0 }
func (e MCPEnvironment) Names() iter.Seq[string]          { return maps.Keys(e.values) }
func (e MCPEnvironment) MarshalJSON() ([]byte, error)     { return json.Marshal(e.values) }
func (e *MCPEnvironment) UnmarshalJSON(body []byte) error { return json.Unmarshal(body, &e.values) }

func (e MCPEnvironment) ValidateStaticValues() error {
	if e.IsZero() {
		return errors.New("at least one value is required")
	}
	for name, value := range e.values {
		if value == "" || strings.ContainsAny(value, "\r\n") {
			return fmt.Errorf("value for %s is empty or spans lines", name)
		}
	}
	return nil
}

func (e MCPEnvironment) Headers() MCPBridgeHeaders { return NewMCPBridgeHeaders(e.values) }

// Select returns the named project variable if it can be delivered to a process.
func (e MCPEnvironment) Select(name string) (MCPEnvironment, bool) {
	value, ok := e.values[name]
	if !ok || strings.ContainsRune(value, 0) {
		return MCPEnvironment{}, false
	}
	return NewMCPEnvironment(map[string]string{name: value}), true
}

// Add delivers allowed process variables and returns the names that require masking.
func (e *MCPEnvironment) Add(source MCPEnvironment, allow func(string) bool, overwrite bool) []string {
	var names []string
	for key, value := range source.values {
		_, exists := e.values[key]
		if (!overwrite && exists) || (allow != nil && !allow(key)) || strings.ContainsRune(value, 0) {
			continue
		}
		if e.values == nil {
			e.values = make(map[string]string)
		}
		e.values[key] = value
		names = append(names, key)
	}
	return names
}

func (e MCPEnvironment) Merge(base map[string]string) map[string]string {
	if e.IsZero() {
		return base
	}
	merged := make(map[string]string, len(base)+len(e.values))
	maps.Copy(merged, base)
	maps.Copy(merged, e.values)
	return merged
}

func (e MCPEnvironment) AppendProcessEnv(base []string, redactor *MCPRedactor) ([]string, error) {
	if e.IsZero() {
		return base, nil
	}
	return InstalledSecretCodec().appendMCPEnvironment(base, e, redactor)
}

func (c SecretCodec) appendMCPEnvironment(base []string, env MCPEnvironment, redactor *MCPRedactor) ([]string, error) {
	for name, value := range env.values {
		var entry string
		if c.mcpEnvironment == nil {
			entry = name + "=" + value
		} else {
			var err error
			entry, err = c.mcpEnvironment(name, value)
			if err != nil {
				return nil, err
			}
		}
		base = append(base, entry)
	}
	if redactor != nil {
		for _, value := range env.values {
			redactor.trackSent(value)
		}
	}
	return base, nil
}
