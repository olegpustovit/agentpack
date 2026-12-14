//go:build (linux || darwin || windows) && (amd64 || arm64)

package harness

import (
	"os"
	"path/filepath"
	"runtime"
	"strings"
	"sync"
	"unsafe"

	"github.com/ebitengine/purego"
)

func NativePlanFor(target Target) func(uint32, ...string) []string {
	find := sync.OnceValue(func() func(uint32, ...string) []string { return FindNativePlan(target) })
	impl := "AGENTPACK_IMPL_HARNESS_" + strings.ToUpper(string(target))
	return func(op uint32, input ...string) []string {
		if os.Getenv(impl) == "go" {
			return nil
		}
		if plan := find(); plan != nil {
			return plan(op, input...)
		}
		return nil
	}
}

func FindNativePlan(target Target) func(uint32, ...string) []string {
	if override := os.Getenv("AGENTPACK_LIB_HARNESS_" + strings.ToUpper(string(target))); override != "" {
		path, err := filepath.Abs(override)
		if err != nil {
			return nil
		}
		args, _ := LoadNativePlan(target, path)
		return args
	}
	exe, err := os.Executable()
	if err != nil {
		return nil
	}
	dir := filepath.Join(filepath.Dir(exe), "..", "agentpack-libs", "harness_"+string(target))
	versions, _ := os.ReadDir(dir)
	for _, version := range versions {
		if args, _ := LoadNativePlan(target, filepath.Join(dir, version.Name(), NativeLibraryName(target))); args != nil {
			return args
		}
	}
	return nil
}

func NativeLibraryName(target Target) string {
	switch runtime.GOOS {
	case "darwin":
		return "libap_harness_" + string(target) + ".dylib"
	case "windows":
		return "ap_harness_" + string(target) + ".dll"
	default:
		return "libap_harness_" + string(target) + ".so"
	}
}

func LoadNativePlan(target Target, path string) (func(uint32, ...string) []string, func()) {
	lookup, unload := openNativeLibrary(path)
	if lookup == nil {
		return nil, nil
	}
	type abiInfo struct {
		size         uint32
		major, minor uint16
		caps         uint64
	}
	type apBuf struct {
		ptr *byte
		len uintptr
	}
	var (
		abi  func(*abiInfo) int32
		open func(*uintptr) int32
		call func(uintptr, uint32, *apBuf, uintptr, *apBuf, uintptr) int32
		free func(apBuf)
	)
	for _, symbol := range []struct {
		name string
		bind any
	}{{"abi", &abi}, {"open", &open}, {"call", &call}, {"free", &free}} {
		addr := lookup("libap_harness_" + string(target) + "_" + symbol.name)
		if addr == 0 {
			unload()
			return nil, nil
		}
		purego.RegisterFunc(symbol.bind, addr)
	}
	var info abiInfo
	size := uint32(unsafe.Sizeof(info))
	info.size = size
	if abi(&info) != 0 || info.major != 1 || info.size != size {
		unload()
		return nil, nil
	}
	var handle uintptr
	if open(&handle) != 0 || handle == 0 {
		unload()
		return nil, nil
	}
	return func(op uint32, input ...string) []string {
		var out apBuf
		data := make([][]byte, len(input))
		buffers := make([]apBuf, len(input))
		for i, arg := range input {
			data[i] = []byte(arg)
			buffers[i] = apBuf{unsafe.SliceData(data[i]), uintptr(len(data[i]))}
		}
		status := call(handle, op, unsafe.SliceData(buffers), uintptr(len(buffers)), &out, 1)
		runtime.KeepAlive(data)
		if out.ptr != nil {
			defer free(out)
		}
		if status != 0 || out.ptr == nil || out.len == 0 || out.len > 1<<20 {
			return nil
		}
		return strings.Split(string(unsafe.Slice(out.ptr, out.len)), "\x00")
	}, unload
}
