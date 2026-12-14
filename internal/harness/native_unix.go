//go:build (linux || darwin) && (amd64 || arm64)

package harness

import "github.com/ebitengine/purego"

func openNativeLibrary(path string) (func(string) uintptr, func()) {
	handle, err := purego.Dlopen(path, purego.RTLD_NOW|purego.RTLD_LOCAL)
	if err != nil {
		return nil, nil
	}
	return func(name string) uintptr {
		addr, _ := purego.Dlsym(handle, name)
		return addr
	}, func() { _ = purego.Dlclose(handle) }
}
