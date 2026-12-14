//go:build amd64 || arm64

package native

import "syscall"

func openLibrary(path string) (lookup func(string) (uintptr, error), unload func(), err error) {
	dll, err := syscall.LoadDLL(path)
	if err != nil {
		return nil, nil, err
	}
	return func(name string) (uintptr, error) {
		proc, err := dll.FindProc(name)
		if err != nil {
			return 0, err
		}
		return proc.Addr(), nil
	}, func() { _ = dll.Release() }, nil
}
