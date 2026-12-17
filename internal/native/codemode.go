//go:build (linux || darwin || windows) && (amd64 || arm64)

package native

import (
	"errors"
	"fmt"
	"unsafe"

	"github.com/ebitengine/purego"
)

// CodeMode binds the cell-local guest ABI. The gateway owns every cell and callback.
type CodeMode struct {
	Open   func(uint64, uintptr, *uintptr, *uintptr) int32
	Close  func(uintptr, uintptr)
	Cancel func(uintptr)
	Call   func(uintptr, uintptr, *byte, uintptr, *uint64, uintptr, *uint64) int32
	Memory func(uintptr, uintptr, uint32, uint32, *byte, uint32) int64
}

// InstalledCodeMode retains the verified library for the lifetime of the gateway.
func InstalledCodeMode(report func(error)) *CodeMode {
	var library *CodeMode
	discoverLibrary("codemode", 1, func(path string) bool {
		var err error
		library, _, err = loadCodeMode(path)
		if err != nil {
			report(err)
		}
		return err == nil
	}, report)
	return library
}

func loadCodeMode(path string) (*CodeMode, func(), error) {
	lookup, unload, err := openLibrary(path)
	if err != nil {
		return nil, nil, err
	}
	var library CodeMode
	var abi func(*abiInfo) int32
	for _, symbol := range []struct {
		name string
		slot any
	}{
		{"abi", &abi}, {"guest_open", &library.Open}, {"guest_close", &library.Close},
		{"guest_cancel", &library.Cancel}, {"guest_call", &library.Call}, {"guest_memory", &library.Memory},
	} {
		addr, err := lookup("libap_codemode_" + symbol.name)
		if err != nil {
			unload()
			return nil, nil, fmt.Errorf("bind Code Mode %s: %w", symbol.name, err)
		}
		purego.RegisterFunc(symbol.slot, addr)
	}
	info := abiInfo{size: uint32(unsafe.Sizeof(abiInfo{}))}
	if abi(&info) != 0 || info.major != 1 || info.size != uint32(unsafe.Sizeof(info)) || info.caps&1 == 0 {
		unload()
		return nil, nil, errors.New("incompatible libap_codemode guest ABI")
	}
	return &library, unload, nil
}
