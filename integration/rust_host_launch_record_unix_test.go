//go:build darwin || linux

package integration

import (
	"strings"
	"testing"
)

func recordLaunchObservation(t *testing.T, normalize *strings.Replacer, args []string, words [][]byte, fake, binaryKey, target, mode, digest string, inventory any, flags map[string]bool) {
	t.Helper()
	argument := func(values []string) []string {
		result := make([]string, len(values))
		for i, value := range values {
			result[i] = normalize.Replace(value)
		}
		return result
	}
	argv := make([]string, len(words))
	for i, word := range words {
		argv[i] = string(word)
	}
	recordGoParity(t, "launch.json", []any{map[string]any{
		"args": argument(args), "argv": argument(argv), "fake": fake, "binary_key": binaryKey,
		"target": target, "mode": mode, "digest": digest, "inventory": inventory, "flags": flags,
	}})
}
