//go:build (linux || darwin || windows) && (amd64 || arm64)

package native

import (
	"fmt"
	"iter"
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
	pmABIMajor        = 1
	pmOpDigest        = 1
	pmOpLockCheck     = 2
	pmOpVerify        = 3
	pmOpStageFiles    = 4
	pmOpArchiveLink   = 5
	pmOpResolveWave   = 6
	pmOpResolveEdge   = 7
	pmOpArchiveEntry  = 8
	pmOpStageClassify = 9
	pmOpStageSnapshot = 10
	pmOK              = 0
	pmUnsupported     = 1
	pmMismatch        = 3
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

func enabledPM() *pmLibrary {
	if os.Getenv("AGENTPACK_IMPL_PM") == "go" {
		return nil
	}
	return processPM()
}

// TreeDigest returns an empty digest and nil error when Go should hash the tree.
func TreeDigest(root string) (string, error) {
	pm := enabledPM()
	if pm == nil {
		return "", nil
	}
	return pm.digest(root)
}

// CheckLockEntries reports whether the library accepted the encoded lock.
// Go handles other results because op 2 cannot identify the offending entry.
func CheckLockEntries(lock lockfile.PackLock) bool {
	if len(lock.Packages) == 0 {
		return false
	}
	pm := enabledPM()
	if pm == nil {
		return false
	}
	for _, pkg := range lock.Packages {
		// Go and Rust lowercase non-ASCII cache identities differently.
		for _, field := range [...]string{pkg.Owner, pkg.Repo, pkg.Commit} {
			if strings.IndexFunc(field, func(r rune) bool { return r > 127 }) >= 0 {
				return false
			}
		}
	}
	data, err := lock.Encode()
	if err != nil {
		return false
	}
	status, err := pm.invoke(pmOpLockCheck, nil, data)
	return err == nil && status == pmOK
}

// VerifyPackage reports whether the library reached a match or mismatch.
func VerifyPackage(root, expected string) (checked, matched bool) {
	pm := enabledPM()
	if pm == nil {
		return false, false
	}
	status, err := pm.invoke(pmOpVerify, nil, []byte(root), []byte(expected))
	if err != nil {
		return false, false
	}
	return status == pmOK || status == pmMismatch, status == pmOK
}

// ArchiveLink reports whether the target may be kept under a clean package parent.
func ArchiveLink(parent, target string) (allowed, checked bool) {
	if runtime.GOOS == "windows" {
		return false, false
	}
	pm := enabledPM()
	if pm == nil {
		return false, false
	}
	status, err := pm.invoke(pmOpArchiveLink, nil, []byte(parent), []byte(target))
	return status == pmOK && err == nil, err == nil && (status == pmOK || status == pmMismatch)
}

// ArchiveEntry plans the action for a decoded entry with a validated output path.
func ArchiveEntry(flags byte, parent, target string) (ArchiveAction, bool) {
	if runtime.GOOS == "windows" {
		return 0, false
	}
	pm := enabledPM()
	if pm == nil {
		return 0, false
	}
	action, ok := pm.decision(pmOpArchiveEntry, append([]byte{flags}, parent...), []byte(target))
	switch ArchiveAction(action) {
	case ArchiveSkip, ArchiveDirectory, ArchiveFile, ArchiveSymlink,
		ArchiveFile | ArchiveExecutable, ArchiveSymlink | ArchiveExecutable:
		return ArchiveAction(action), ok
	default:
		return 0, false
	}
}

// StageFiles lists a regular package tree. Go handles links and walk errors.
func StageFiles(root string) ([]string, bool) {
	pm := enabledPM()
	if pm == nil || runtime.GOOS == "windows" {
		return nil, false
	}
	files, ok := pm.list(pmOpStageFiles, []byte(root))
	if !ok {
		return nil, false
	}
	for _, file := range files {
		if !filepath.IsLocal(file) || filepath.Clean(file) != file {
			return nil, false
		}
	}
	return files, true
}

// StageSnapshot returns the Go metadata fingerprint and regular-file listing
// from one walk. An empty digest with attempted set tells the caller to use
// the Go walk directly, since the older native listing also needs a regular tree.
func StageSnapshot(root string) (digest string, files []string, attempted bool) {
	if runtime.GOOS != "linux" {
		return "", nil, false
	}
	pm := enabledPM()
	if pm == nil || pm.info.caps&(1<<(pmOpStageSnapshot-1)) == 0 {
		return "", nil, false
	}
	records, ok := pm.list(pmOpStageSnapshot, []byte(root))
	if !ok || len(records) == 0 || len(records[0]) != 64 {
		return "", nil, true
	}
	for _, file := range records[1:] {
		if !filepath.IsLocal(file) || filepath.Clean(file) != file {
			return "", nil, true
		}
	}
	return records[0], records[1:], true
}

// ClassifyStageFiles plans source handling before Go opens or renders the files.
func ClassifyStageFiles(paths iter.Seq[string], bareSkill string) ([]StageFileClass, bool) {
	if runtime.GOOS == "windows" {
		return nil, false
	}
	pm := enabledPM()
	if pm == nil {
		return nil, false
	}
	var input strings.Builder
	count := 0
	for path := range paths {
		if path == "" || strings.ContainsRune(path, 0) || filepath.Clean(path) != path {
			return nil, false
		}
		input.WriteString(path)
		input.WriteByte(0)
		count++
	}
	if count == 0 {
		return nil, false
	}
	output, ok := pm.list(pmOpStageClassify, []byte(input.String()), []byte(bareSkill))
	if !ok || len(output) != count {
		return nil, false
	}
	classes := make([]StageFileClass, count)
	for i, record := range output {
		switch {
		case record == "":
		case record == "m":
			classes[i].Markdown = true
		case strings.HasPrefix(record, "sskills/"):
			classes[i].SupportPath = record[1:]
		default:
			return nil, false
		}
	}
	return classes, true
}

// ResolveWave removes duplicate pending modules in first-seen order.
func ResolveWave(pending string) ([]string, bool) {
	pm := enabledPM()
	if pm == nil {
		return nil, false
	}
	return pm.list(pmOpResolveWave, []byte(pending))
}

func ResolveEdge(flags byte, exact, current string) (ResolveEdgeAction, bool) {
	pm := enabledPM()
	if pm == nil {
		return 0, false
	}
	action, ok := pm.decision(pmOpResolveEdge, append([]byte{flags}, exact...), []byte(current))
	return ResolveEdgeAction(action), ok && action <= byte(ResolveConflict)
}

func (pm *pmLibrary) decision(op uint32, inputs ...[]byte) (byte, bool) {
	var output apBuf
	status, err := pm.invoke(op, &output, inputs...)
	if output.ptr != nil {
		defer pm.free(output)
	}
	if err != nil || status != pmOK || output.ptr == nil || output.len != 1 {
		return 0, false
	}
	return *output.ptr, true
}

func (pm *pmLibrary) list(op uint32, inputs ...[]byte) ([]string, bool) {
	var output apBuf
	status, err := pm.invoke(op, &output, inputs...)
	if output.ptr != nil {
		defer pm.free(output)
	}
	if err != nil || status != pmOK || output.ptr == nil {
		return nil, false
	}
	if output.len == 0 {
		return nil, true
	}
	listing := string(unsafe.Slice(output.ptr, output.len))
	if listing[len(listing)-1] != 0 {
		return nil, false
	}
	return strings.Split(listing[:len(listing)-1], "\x00"), true
}

func (pm *pmLibrary) invoke(op uint32, output *apBuf, inputs ...[]byte) (int32, error) {
	// ABI minor 0 libraries supplied ops 1–3 without a capability mask.
	if op > pmOpVerify && pm.info.caps&(uint64(1)<<(op-1)) == 0 {
		return pmUnsupported, nil
	}
	var handle uintptr
	switch status := pm.open(&handle); status {
	case pmUnsupported:
		return status, nil
	case pmOK:
		defer pm.close(handle)
	default:
		return status, fmt.Errorf("open libap_pm: status %d", status)
	}

	var buffers [2]apBuf
	for i, input := range inputs {
		buffers[i] = apBuf{ptr: unsafe.SliceData(input), len: uintptr(len(input))}
	}
	var nout uintptr
	if output != nil {
		nout = 1
	}
	status := pm.call(handle, op, &buffers[0], uintptr(len(inputs)), output, nout)
	runtime.KeepAlive(inputs)
	return status, nil
}

func (pm *pmLibrary) digest(root string) (string, error) {
	var output apBuf
	status, err := pm.invoke(pmOpDigest, &output, []byte(root))
	if err != nil {
		return "", err
	}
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
	var pm *pmLibrary
	FindInstalledLibrary("pm", pmABIMajor, func(path string) bool {
		pm, _ = loadPM(path)
		return pm != nil
	})
	return pm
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
