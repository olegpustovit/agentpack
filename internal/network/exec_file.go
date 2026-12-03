package network

import (
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"strings"
)

// FileOp is a code mode file tool: read, write, edit (exact replacement) or patch (Codex's
// apply_patch format), run on the chat's machine in place of the agent's own file tools.
type FileOp struct {
	Op         string `json:"op"`
	Path       string `json:"path,omitempty"`
	Content    string `json:"content,omitempty"`
	Old        string `json:"old,omitempty"`
	New        string `json:"new,omitempty"`
	ReplaceAll bool   `json:"replace_all,omitempty"`
	Offset     int    `json:"offset,omitempty"`
	Limit      int    `json:"limit,omitempty"`
	Patch      string `json:"patch,omitempty"`
}

// FileChange is one file a write, edit or patch changed, for the row's diff.
type FileChange struct {
	Path, Old, New string
}

// readFileLimit bounds what one read returns; offset and limit page through larger files.
const readFileLimit = 256 << 10

// Title names the operation on its row and in a prompt.
func (op FileOp) Title() string {
	if op.Op == "patch" {
		return "apply_patch"
	}
	return op.Op + " " + op.Path
}

// Mutates is true for every operation except read.
func (op FileOp) Mutates() bool { return op.Op != "read" }

// RunFileOp runs op with relative paths under dir. It returns the text a script receives and
// the files it changed.
func RunFileOp(dir string, op FileOp) (string, []FileChange, error) {
	abs := func(path string) (string, error) {
		if strings.TrimSpace(path) == "" {
			return "", errors.New(op.Op + " needs a path")
		}
		if !filepath.IsAbs(path) {
			path = filepath.Join(dir, path)
		}
		return filepath.Clean(path), nil
	}
	switch op.Op {
	case "read":
		path, err := abs(op.Path)
		if err != nil {
			return "", nil, err
		}
		data, err := os.ReadFile(path)
		if err != nil {
			return "", nil, err
		}
		text := string(data)
		if op.Offset > 0 || op.Limit > 0 {
			lines := strings.SplitAfter(text, "\n")
			start := min(max(op.Offset-1, 0), len(lines))
			end := len(lines)
			if op.Limit > 0 {
				end = min(start+op.Limit, end)
			}
			text = strings.Join(lines[start:end], "")
		}
		if len(text) > readFileLimit {
			return "", nil, fmt.Errorf("%s is %d bytes; read it in parts with offset and limit (lines)", op.Path, len(text))
		}
		return text, nil, nil
	case "write":
		path, err := abs(op.Path)
		if err != nil {
			return "", nil, err
		}
		old, _ := os.ReadFile(path)
		if err := writeKeepingMode(path, op.Content); err != nil {
			return "", nil, err
		}
		return "wrote " + op.Path, []FileChange{{path, string(old), op.Content}}, nil
	case "edit":
		path, err := abs(op.Path)
		if err != nil {
			return "", nil, err
		}
		if op.Old == "" || op.Old == op.New {
			return "", nil, errors.New("edit needs old and a different new")
		}
		data, err := os.ReadFile(path)
		if err != nil {
			return "", nil, err
		}
		text := string(data)
		count := strings.Count(text, op.Old)
		switch {
		case count == 0:
			return "", nil, fmt.Errorf("old was not found in %s", op.Path)
		case count > 1 && !op.ReplaceAll:
			return "", nil, fmt.Errorf("old occurs %d times in %s; add context to make it unique, or pass replace_all", count, op.Path)
		}
		if !op.ReplaceAll {
			count = 1
		}
		updated := strings.Replace(text, op.Old, op.New, count)
		if err := writeKeepingMode(path, updated); err != nil {
			return "", nil, err
		}
		return fmt.Sprintf("edited %s (%d replaced)", op.Path, count), []FileChange{{path, text, updated}}, nil
	case "patch":
		return applyPatch(dir, op.Patch)
	}
	return "", nil, fmt.Errorf("unknown file operation %q", op.Op)
}

func writeKeepingMode(path, content string) error {
	mode := os.FileMode(0o644)
	if info, err := os.Stat(path); err == nil {
		mode = info.Mode().Perm()
	} else if err := os.MkdirAll(filepath.Dir(path), 0o755); err != nil {
		return err
	}
	return os.WriteFile(path, []byte(content), mode)
}

// applyPatch applies Codex's apply_patch format: Add, Delete and Update File sections, an
// optional Move to, and @@ hunks of " ", "-" and "+" lines. Every hunk is checked before any
// file is written, so a patch that does not apply changes nothing.
func applyPatch(dir, patch string) (string, []FileChange, error) {
	lines := strings.Split(strings.ReplaceAll(strings.TrimSpace(patch), "\r\n", "\n"), "\n")
	if len(lines) < 2 || strings.TrimSpace(lines[0]) != "*** Begin Patch" || strings.TrimSpace(lines[len(lines)-1]) != "*** End Patch" {
		return "", nil, errors.New("a patch starts with *** Begin Patch and ends with *** End Patch")
	}
	lines = lines[1 : len(lines)-1]
	resolve := func(path string) string {
		path = strings.TrimSpace(path)
		if !filepath.IsAbs(path) {
			path = filepath.Join(dir, path)
		}
		return filepath.Clean(path)
	}
	type write struct {
		path, content string
		remove        bool
	}
	var writes []write
	var changes []FileChange
	var summary []string
	for i := 0; i < len(lines); {
		header := lines[i]
		i++
		switch {
		case strings.HasPrefix(header, "*** Add File: "):
			name := strings.TrimPrefix(header, "*** Add File: ")
			var body []string
			for ; i < len(lines) && !strings.HasPrefix(lines[i], "*** "); i++ {
				if !strings.HasPrefix(lines[i], "+") {
					return "", nil, fmt.Errorf("Add File %s: every line starts with +", name)
				}
				body = append(body, lines[i][1:])
			}
			content := strings.Join(body, "\n") + "\n"
			writes = append(writes, write{path: resolve(name), content: content})
			changes = append(changes, FileChange{resolve(name), "", content})
			summary = append(summary, "A "+name)
		case strings.HasPrefix(header, "*** Delete File: "):
			name := strings.TrimPrefix(header, "*** Delete File: ")
			old, err := os.ReadFile(resolve(name))
			if err != nil {
				return "", nil, err
			}
			writes = append(writes, write{path: resolve(name), remove: true})
			changes = append(changes, FileChange{resolve(name), string(old), ""})
			summary = append(summary, "D "+name)
		case strings.HasPrefix(header, "*** Update File: "):
			name := strings.TrimPrefix(header, "*** Update File: ")
			data, err := os.ReadFile(resolve(name))
			if err != nil {
				return "", nil, err
			}
			target := name
			if i < len(lines) && strings.HasPrefix(lines[i], "*** Move to: ") {
				target = strings.TrimPrefix(lines[i], "*** Move to: ")
				i++
			}
			file := strings.Split(string(data), "\n")
			cursor := 0
			for i < len(lines) && (!strings.HasPrefix(lines[i], "*** ") || lines[i] == "*** End of File") {
				if lines[i] == "*** End of File" {
					i++
					continue
				}
				anchor := strings.TrimSpace(strings.TrimPrefix(lines[i], "@@"))
				if strings.HasPrefix(lines[i], "@@") {
					i++
					if anchor != "" {
						at := findLines(file, []string{anchor}, cursor)
						if at < 0 {
							return "", nil, fmt.Errorf("Update File %s: no line %q", name, anchor)
						}
						cursor = at + 1
					}
				}
				var old, updated []string
				for ; i < len(lines) && !strings.HasPrefix(lines[i], "@@") && !strings.HasPrefix(lines[i], "*** "); i++ {
					line := lines[i]
					kind, text := " ", line
					if line != "" {
						kind, text = line[:1], line[1:]
					}
					switch kind {
					case " ":
						old, updated = append(old, text), append(updated, text)
					case "-":
						old = append(old, text)
					case "+":
						updated = append(updated, text)
					default:
						return "", nil, fmt.Errorf("Update File %s: hunk line %q starts with neither space, - nor +", name, line)
					}
				}
				at := findLines(file, old, cursor)
				if at < 0 {
					return "", nil, fmt.Errorf("Update File %s: these lines were not found:\n%s", name, strings.Join(old, "\n"))
				}
				file = append(file[:at], append(updated, file[at+len(old):]...)...)
				cursor = at + len(updated)
			}
			content := strings.Join(file, "\n")
			if target != name {
				writes = append(writes, write{path: resolve(name), remove: true})
				changes = append(changes, FileChange{resolve(name), string(data), ""})
			}
			writes = append(writes, write{path: resolve(target), content: content})
			changes = append(changes, FileChange{resolve(target), string(data), content})
			summary = append(summary, "M "+target)
		case strings.TrimSpace(header) == "":
		default:
			return "", nil, fmt.Errorf("unexpected patch line %q", header)
		}
	}
	for _, w := range writes {
		var err error
		if w.remove {
			err = os.Remove(w.path)
		} else {
			err = writeKeepingMode(w.path, w.content)
		}
		if err != nil {
			return "", nil, err
		}
	}
	return strings.Join(summary, "\n"), changes, nil
}

// findLines is the first index at or after from where want occurs in file, comparing exactly,
// then ignoring trailing and then surrounding whitespace, as Codex does.
func findLines(file, want []string, from int) int {
	if len(want) == 0 {
		return min(from, len(file))
	}
	for _, norm := range []func(string) string{
		func(s string) string { return s },
		func(s string) string { return strings.TrimRight(s, " \t") },
		strings.TrimSpace,
	} {
		for at := from; at+len(want) <= len(file); at++ {
			match := true
			for j, line := range want {
				if norm(file[at+j]) != norm(line) {
					match = false
					break
				}
			}
			if match {
				return at
			}
		}
	}
	return -1
}
