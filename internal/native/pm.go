//go:build (linux || darwin || windows) && (amd64 || arm64)

package native

import (
	"fmt"
	"os"
	"path/filepath"
	"runtime"
	"strings"
	"sync"
	"unsafe"

	"github.com/ebitengine/purego"
	"github.com/olegpustovit/agentpack/internal/lockfile"
)

const (
	pmABIMajor    = 1
	pmOpDigest    = 1
	pmOK          = 0
	pmUnsupported = 1
)

// These layouts match rustlibs/ap_abi.h.
type abiInfo struct {
	size         uint32
	major, minor uint16
	caps         uint64
}

type apBuf struct {
	ptr *byte
	len uintptr
}

type pmLibrary struct {
	info   abiInfo
	open   func(*uintptr) int32
	call   func(uintptr, uint32, *apBuf, uintptr, *apBuf, uintptr) int32
	free   func(apBuf)
	close  func(uintptr)
	unload func()
}

// Discover the library on first use and keep it loaded for the process lifetime.
var processPM = sync.OnceValue(findPM)

// TreeDigest returns an empty digest and nil error when Go should hash the tree.
func TreeDigest(root string) (string, error) {
	if os.Getenv("AGENTPACK_IMPL_PM") == "go" {
		return "", nil
	}
	pm := processPM()
	if pm == nil {
		return "", nil
	}
	return pm.digest(root)
}

func (pm *pmLibrary) digest(root string) (string, error) {
	var handle uintptr
	switch status := pm.open(&handle); status {
	case pmUnsupported:
		return "", nil
	case pmOK:
		defer pm.close(handle)
	default:
		return "", fmt.Errorf("open libap_pm: status %d", status)
	}

	path := []byte(root)
	input := apBuf{ptr: unsafe.SliceData(path), len: uintptr(len(path))}
	var output apBuf
	status := pm.call(handle, pmOpDigest, &input, 1, &output, 1)
	runtime.KeepAlive(path)
	if output.ptr != nil {
		defer pm.free(output)
	}
	switch status {
	case pmUnsupported:
		return "", nil
	case pmOK:
		if output.ptr != nil && output.len == uintptr(len(lockfile.ContentHashPrefix)+64) {
			digest := string(unsafe.Slice(output.ptr, output.len))
			if strings.HasPrefix(digest, lockfile.ContentHashPrefix) && lockfile.ValidContentHash(digest) {
				return digest, nil
			}
		}
		return "", fmt.Errorf("hash package tree %s with libap_pm: invalid digest", root)
	default:
		return "", fmt.Errorf("hash package tree %s with libap_pm: status %d", root, status)
	}
}

func findPM() *pmLibrary {
	if override := os.Getenv("AGENTPACK_LIB_PM"); override != "" {
		path, err := filepath.Abs(override)
		if err != nil {
			return nil
		}
		pm, _ := loadPM(path)
		return pm
	}
	exe, err := os.Executable()
	if err != nil {
		return nil
	}
	dir := filepath.Join(filepath.Dir(exe), "..", "agentpack-libs", "pm")
	versions, err := os.ReadDir(dir)
	if err != nil {
		return nil
	}
	for _, version := range versions {
		if pm, err := loadPM(filepath.Join(dir, version.Name(), pmLibraryName())); err == nil {
			return pm
		}
	}
	return nil
}

func pmLibraryName() string {
	switch runtime.GOOS {
	case "darwin":
		return "libap_pm.dylib"
	case "windows":
		return "libap_pm.dll"
	default:
		return "libap_pm.so"
	}
}

func loadPM(path string) (*pmLibrary, error) {
	lookup, unload, err := openLibrary(path)
	if err != nil {
		return nil, err
	}
	pm := &pmLibrary{unload: unload}
	prefix := "ap_pm_"
	abiSymbol, err := lookup(prefix + "abi")
	if err != nil {
		// The Rust workspace exports the library name as its symbol prefix.
		prefix = "libap_pm_"
		abiSymbol, err = lookup(prefix + "abi")
		if err != nil {
			unload()
			return nil, err
		}
	}
	var abi func(*abiInfo) int32
	purego.RegisterFunc(&abi, abiSymbol)
	pm.info.size = uint32(unsafe.Sizeof(pm.info))
	if status := abi(&pm.info); status != pmOK || pm.info.major != pmABIMajor || pm.info.size != uint32(unsafe.Sizeof(pm.info)) {
		unload()
		return nil, fmt.Errorf("incompatible libap_pm ABI: status %d, major %d, size %d", status, pm.info.major, pm.info.size)
	}
	for _, symbol := range []struct {
		name string
		bind any
	}{
		{"open", &pm.open}, {"call", &pm.call}, {"free", &pm.free}, {"close", &pm.close},
	} {
		addr, err := lookup(prefix + symbol.name)
		if err != nil {
			unload()
			return nil, err
		}
		purego.RegisterFunc(symbol.bind, addr)
	}
	return pm, nil
}
