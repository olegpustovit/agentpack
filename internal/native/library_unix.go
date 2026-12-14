//go:build (linux || darwin) && (amd64 || arm64)

package native

import "github.com/ebitengine/purego"

func openLibrary(path string) (lookup func(string) (uintptr, error), unload func(), err error) {
	handle, err := purego.Dlopen(path, purego.RTLD_NOW|purego.RTLD_LOCAL)
	if err != nil {
		return nil, nil, err
	}
	return func(name string) (uintptr, error) { return purego.Dlsym(handle, name) },
		func() { _ = purego.Dlclose(handle) }, nil
}
