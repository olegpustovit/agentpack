//go:build (linux || darwin) && (amd64 || arm64)

package state

import "github.com/ebitengine/purego"

func init() {
	loadDBSymbols = func(path string) (func(string, any) bool, func()) {
		handle, err := purego.Dlopen(path, purego.RTLD_NOW|purego.RTLD_LOCAL)
		if err != nil {
			return nil, nil
		}
		return func(name string, target any) bool {
			addr, err := purego.Dlsym(handle, name)
			if err != nil {
				return false
			}
			purego.RegisterFunc(target, addr)
			return true
		}, func() { _ = purego.Dlclose(handle) }
	}
}
