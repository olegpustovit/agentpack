//go:build amd64 || arm64

package harness

import "syscall"

func openNativeLibrary(path string) (func(string) uintptr, func()) {
	dll, err := syscall.LoadDLL(path)
	if err != nil {
		return nil, nil
	}
	return func(name string) uintptr {
		proc, err := dll.FindProc(name)
		if err != nil {
			return 0
		}
		return proc.Addr()
	}, func() { _ = dll.Release() }
}
