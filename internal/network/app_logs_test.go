package network

import (
	"os"
	"path/filepath"
	"strings"
	"testing"
	"unicode/utf8"
)

func TestAppLogRedactionAcrossChunks(t *testing.T) {
	f := newAppRedactor(map[string]string{"TOKEN": "sec🛰ret", "SHORT": "sec", "GIT_CONFIG_VALUE_1": "Authorization: Basic Zml4dHVyZQ=="})
	chunks := []string{"begin se", "c\x1b[3", "1m\xf0\x9f", "\x9b\xb0ret\x1b[0m\r\n", "done\nhttp Zml4dHVyZQ==\n"}
	var output strings.Builder
	for i, chunk := range chunks {
		output.WriteString(f.filter(chunk, i == len(chunks)-1))
	}
	if got := output.String(); got != "begin [redacted]\ndone\nhttp [redacted]\n" {
		t.Fatalf("unexpected tail %q", got)
	}
}

func TestAppLogTailStaysBoundedAndUTF8(t *testing.T) {
	logs := &appLog{file: filepath.Join(t.TempDir(), "tail.json"), changed: make(chan struct{})}
	logs.append(strings.Repeat("é", appLogLimit))
	for range 5000 {
		logs.append(".")
	}
	tail := logTail(logs.text.String(), logs.offset != 0, AppLogReadLimit)
	if logs.text.Len() > appLogLimit || !tail.Truncated || !utf8.ValidString(tail.Text) || !strings.HasSuffix(tail.Text, strings.Repeat(".", 5000)) {
		t.Fatal("unexpected bounded log tail")
	}
	// 5,001 appends inside one save interval write the file once; finish writes the rest.
	data, err := os.ReadFile(logs.file)
	if err != nil || strings.Contains(string(data), ".") {
		t.Fatalf("tail rewritten on every append: %v", err)
	}
	if err := logs.finish(); err != nil {
		t.Fatal(err)
	}
	if data, err := os.ReadFile(logs.file); err != nil || !strings.Contains(string(data), strings.Repeat(".", 5000)) {
		t.Fatalf("finish did not save the tail: %v", err)
	}
}
