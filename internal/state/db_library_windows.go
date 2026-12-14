//go:build amd64 || arm64

package state

import (
	"path/filepath"
	"syscall"

	"github.com/ebitengine/purego"
)

func init() {
	loadDBSymbols = func(path string) (func(string, any) bool, func()) {
		if !filepath.IsAbs(path) {
			return nil, nil
		}
		dll, err := syscall.LoadDLL(path)
		if err != nil {
			return nil, nil
		}
		return func(name string, target any) bool {
			proc, err := dll.FindProc(name)
			if err != nil {
				return false
			}
			purego.RegisterFunc(target, proc.Addr())
			return true
		}, func() { _ = dll.Release() }
	}
}
