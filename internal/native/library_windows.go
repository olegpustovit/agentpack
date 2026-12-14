//go:build amd64 || arm64

package native

import "golang.org/x/sys/windows"

func openLibrary(path string) (lookup func(string) (uintptr, error), unload func(), err error) {
	dll, err := windows.LoadLibraryEx(path, 0, windows.LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR|windows.LOAD_LIBRARY_SEARCH_SYSTEM32)
	if err != nil {
		return nil, nil, err
	}
	return func(name string) (uintptr, error) {
		return windows.GetProcAddress(dll, name)
	}, func() { _ = windows.FreeLibrary(dll) }, nil
}
