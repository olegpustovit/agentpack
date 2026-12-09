package cache

import (
	"io/fs"
	"strings"
)

const (
	PortableTreeMaxBytes = 1 << 20
	PortableTreeMaxFiles = 512
)

// PortableTreePath checks a slash-separated package path on every host.
func PortableTreePath(name string) bool {
	if !fs.ValidPath(name) || name == "." || len(name) > 512 || strings.Count(name, "/") >= 32 {
		return false
	}
	for part := range strings.SplitSeq(name, "/") {
		if len(part) > 255 || strings.TrimRight(part, " .") != part || strings.ContainsAny(part, `<>:"\|?*`) || strings.ContainsFunc(part, func(r rune) bool { return r < 32 }) {
			return false
		}
		stem, _, _ := strings.Cut(strings.ToUpper(part), ".")
		switch strings.TrimRight(stem, " ") {
		case "CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8", "COM9", "COM¹", "COM²", "COM³", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9", "LPT¹", "LPT²", "LPT³":
			return false
		}
		if strings.EqualFold(part, ".git") {
			return false
		}
	}
	return true
}
