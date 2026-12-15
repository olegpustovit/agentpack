package native

import (
	"bytes"
	"encoding/json"
	"slices"
	"strconv"
	"strings"
	"sync"
	"unicode/utf8"
)

// Keep these ABI limits in sync with libap_secrets op 10.
const (
	mcpVaultScreenMaxPatterns     = 256
	mcpVaultScreenMaxWork         = 16 << 20
	mcpVaultScreenMaxPatternBytes = 2 << 20
)

// MCPRedactor owns the secret values used to screen a Code Mode connection.
// Staged values are set during connection setup. Vault values can rotate while
// the connection is in use, and every dispatched value remains screened.
type MCPRedactor struct {
	mu     sync.Mutex
	sent   [][]byte
	staged []string
}

func (r *MCPRedactor) TrackHeaders(headers MCPBridgeHeaders) {
	for _, value := range headers.values {
		r.trackSent(value)
		r.trackSent(strings.TrimPrefix(value, "Bearer "))
	}
}

func (r *MCPRedactor) TrackStagedHeaders(headers map[string]string) {
	for _, value := range headers {
		r.TrackStagedValue(value)
		if token, ok := strings.CutPrefix(value, "Bearer "); ok {
			r.TrackStagedValue(token)
		}
	}
}

func (r *MCPRedactor) TrackStagedValue(value string) {
	r.staged = append(r.staged, value)
}

func (r *MCPRedactor) trackSent(value string) {
	if value == "" {
		return
	}
	encoded, _ := json.Marshal(value)
	encoded = encoded[1 : len(encoded)-1]
	r.mu.Lock()
	defer r.mu.Unlock()
	if !slices.ContainsFunc(r.sent, func(before []byte) bool { return bytes.Equal(before, encoded) }) {
		r.sent = append(r.sent, encoded)
	}
}

// ContainsSent checks a serialized server result or catalog for Vault values.
func (r *MCPRedactor) ContainsSent(data []byte) bool {
	r.mu.Lock()
	defer r.mu.Unlock()
	if len(r.sent) == 0 || len(data) == 0 {
		return false
	}
	return InstalledSecretCodec().containsMCPSent(data, r.sent)
}

func (c SecretCodec) containsMCPSent(data []byte, sent [][]byte) bool {
	if c.mcpVaultScreen != nil && mcpVaultScreenEligible(data, sent) {
		matched, err := c.mcpVaultScreen(data, sent)
		// An advertised operation must confirm the output is safe before it leaves the adapter.
		return err != nil || matched
	}
	return slices.ContainsFunc(sent, func(secret []byte) bool { return bytes.Contains(data, secret) })
}

func mcpVaultScreenEligible(data []byte, sent [][]byte) bool {
	if len(sent) == 0 || len(sent) > mcpVaultScreenMaxPatterns || len(data) > mcpVaultScreenMaxWork/len(sent) || !utf8.Valid(data) {
		return false
	}
	remaining := mcpVaultScreenMaxPatternBytes
	for _, value := range sent {
		if len(value) > remaining {
			return false
		}
		remaining -= len(value)
	}
	return true
}

// ErrorDetail drops error detail that echoes a Vault value and masks staged
// values and arguments in other error messages.
func (r *MCPRedactor) ErrorDetail(detail string, input json.RawMessage) string {
	encoded, _ := json.Marshal(detail)
	if r.ContainsSent(encoded) || r.ContainsSent([]byte(detail)) {
		return ""
	}
	var arguments any
	decoder := json.NewDecoder(bytes.NewReader(input))
	decoder.UseNumber()
	if decoder.Decode(&arguments) != nil {
		return "[redacted]"
	}
	var matches []string
	add := func(value string) {
		if value != "" && strings.Contains(detail, value) {
			matches = append(matches, value)
		}
	}
	addString := func(value string) {
		add(value)
		quoted := strconv.Quote(value)
		add(quoted[1 : len(quoted)-1])
		encoded, _ := json.Marshal(value)
		add(string(encoded[1 : len(encoded)-1]))
	}
	for _, value := range r.staged {
		addString(value)
	}
	var walk func(any)
	walk = func(value any) {
		switch value := value.(type) {
		case map[string]any:
			for _, child := range value {
				walk(child)
			}
		case []any:
			for _, child := range value {
				walk(child)
			}
		case string:
			addString(value)
		case json.Number:
			add(value.String())
		case bool:
			add(strconv.FormatBool(value))
		}
	}
	walk(arguments)
	if len(matches) == 0 {
		return detail
	}
	// Prefer the whole value when one argument is a prefix of another.
	slices.SortFunc(matches, func(a, b string) int { return len(b) - len(a) })
	var replacements []string
	for _, value := range matches {
		replacements = append(replacements, value, "[redacted]")
	}
	return strings.NewReplacer(replacements...).Replace(detail)
}
