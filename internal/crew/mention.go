package crew

import (
	"strings"
	"unicode"
	"unicode/utf8"
)

// Mentioned returns the indexes of the names text names with @Name, in text order, each once.
// It matches ui/src/features/threads/context.ts mentioned(): case-insensitive, the @ at the start
// or after whitespace, the name not followed by an ASCII word character or hyphen, and the longer
// name where two start at one @. testdata/mentions.json holds the cases both must pass.
func Mentioned(text string, names []string) []int {
	var out []int
	seen := map[int]bool{}
	for at := 0; at < len(text); at++ {
		if text[at] != '@' {
			continue
		}
		if at > 0 {
			if r, _ := utf8.DecodeLastRuneInString(text[:at]); !unicode.IsSpace(r) {
				continue
			}
		}
		best := -1
		for i, name := range names {
			end := at + 1 + len(name)
			if name == "" || end > len(text) || !strings.EqualFold(text[at+1:end], name) || end < len(text) && wordByte(text[end]) {
				continue
			}
			if best < 0 || len(name) > len(names[best]) {
				best = i
			}
		}
		if best >= 0 && !seen[best] {
			seen[best] = true
			out = append(out, best)
		}
	}
	return out
}

func wordByte(b byte) bool {
	return b == '_' || b == '-' || b >= '0' && b <= '9' || b >= 'a' && b <= 'z' || b >= 'A' && b <= 'Z'
}
