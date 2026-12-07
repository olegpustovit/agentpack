package paths

import (
	"fmt"
	"io"
	"os"
)

// ReadRegularMetadata reads a small regular file without following its final symlink.
func ReadRegularMetadata(path string) ([]byte, error) {
	const limit = 1 << 20
	info, err := os.Lstat(path)
	if err != nil {
		return nil, err
	}
	if !info.Mode().IsRegular() || info.Size() > limit {
		return nil, fmt.Errorf("invalid metadata file")
	}
	f, err := os.OpenFile(path, metadataReadFlags, 0)
	if err != nil {
		return nil, err
	}
	defer f.Close()
	opened, err := f.Stat()
	if err != nil {
		return nil, err
	}
	if !opened.Mode().IsRegular() || !os.SameFile(info, opened) {
		return nil, fmt.Errorf("metadata file changed")
	}
	data, err := io.ReadAll(io.LimitReader(f, limit+1))
	if len(data) > limit {
		return nil, fmt.Errorf("Git metadata file exceeds size limit")
	}
	return data, err
}
