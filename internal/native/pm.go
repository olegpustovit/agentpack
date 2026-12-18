//go:build (linux || darwin || windows) && (amd64 || arm64)

package native

import (
	"bytes"
	"encoding/binary"
	"encoding/json"
	"fmt"
	"iter"
	"os"
	"path/filepath"
	"runtime"
	"strings"
	"sync"
	"unsafe"

	"github.com/ebitengine/purego"
)

const (
	pmDigestPrefix                   = "sha256-tree-v2:"
	pmABIMajor                       = 1
	pmOpDigest                       = 1
	pmOpLockCheck                    = 2
	pmOpVerify                       = 3
	pmOpStageFiles                   = 4
	pmOpArchiveLink                  = 5
	pmOpResolveWave                  = 6
	pmOpResolveEdge                  = 7
	pmOpArchiveEntry                 = 8
	pmOpStageClassify                = 9
	pmOpStageSnapshot                = 10
	pmOpResolveCandidate             = 11
	pmOpArchivePackageRoot           = 12
	pmOpArchiveHeader                = 13
	pmOpManifestStubs                = 14
	pmOpProjectManifestStubs         = 15
	pmOpStageOverlay                 = 16
	pmOpLockPins                     = 17
	pmOpPrepareTree                  = 18
	pmOpPrepareProjectTree           = 19
	pmOpMaterializeMarketplace       = 20
	pmOpMaterializeLinkedMarketplace = 21
	pmOpMaterializeWindowsLinks      = 22
	pmOpDecodeProjectLock            = 23
	pmOpDecodeProjectManifest        = 24
	pmOpNormalizeTree                = 25
	pmOpPeerArchiveEntry             = 26
	pmOpGitRef                       = 27
	pmOpGitHubCacheKey               = 28
	pmOpGitTags                      = 29
	pmOpStagedManifest               = 30
	pmOpStageSeed                    = 31
	pmOK                             = 0
	pmUnsupported                    = 1
	pmFailed                         = 2
	pmMismatch                       = 3
	pmPackageLayout                  = 4
	pmNeedsProjectManifest           = 5
	pmNeedsMarketplace               = 6
	pmWindowsExecutableStream        = 1 << 32
	pmWindowsStageFiles              = 1 << 33
	pmConcurrentHandle               = 1 << 34
	pmProjectDocumentsABI            = 30
	pmByteFieldsABI                  = 31
	pmPackagePreparationABI          = 32
	pmWindowsPathBytesABI            = 33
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
	info         abiInfo
	open         func(*uintptr) int32
	call         func(uintptr, uint32, *apBuf, uintptr, *apBuf, uintptr) int32
	free         func(apBuf)
	close        func(uintptr)
	unload       func()
	sharedHandle func() (uintptr, int32)
}

// Discover the library on first use and keep it loaded for the process lifetime.
var processPM = sync.OnceValue(findPM)

func enabledPM() *pmLibrary {
	if os.Getenv("AGENTPACK_IMPL_PM") == "go" {
		return nil
	}
	return processPM()
}

// TreeDigest hashes a package using the installed PM library.
func TreeDigest(root string) (string, error) {
	pm := processPM()
	if pm == nil || runtime.GOOS == "windows" && pm.info.caps&pmWindowsExecutableStream == 0 {
		return "", fmt.Errorf("hash package tree %s: a compatible libap_pm is required", root)
	}
	return pm.digest(root)
}

// NormalizeCacheTree applies the vendor layout without hashing unrelated files.
func NormalizeCacheTree(root string, loadProject func() (string, string, string, error), materialize func() error) (bool, error) {
	pm := enabledPM()
	if pm == nil || pm.info.caps&(1<<(pmOpNormalizeTree-1)) == 0 {
		return false, nil
	}
	var output apBuf
	status, err := pm.invokePreparation(pmOpNormalizeTree, &output, loadProject, materialize, []byte(root))
	if output.ptr != nil {
		defer pm.free(output)
	}
	if err != nil {
		return true, err
	}
	switch status {
	case pmOK:
		return true, nil
	case pmUnsupported:
		return false, nil
	default:
		if output.ptr != nil && output.len != 0 {
			return true, fmt.Errorf("normalize package tree with libap_pm: %s", unsafe.Slice(output.ptr, output.len))
		}
		return true, fmt.Errorf("normalize package tree %s with libap_pm: status %d", root, status)
	}
}

// PrepareCacheTree normalizes and hashes an exclusively owned temporary directory.
// It loads validated project fields only when the native library requests them.
// Only unsupported means the caller may fall back on the same input tree.
func PrepareCacheTree(root, expected string, loadProject func() (name, version, description string, err error), materialize func() error) (PreparedCacheTree, bool, error) {
	pm := enabledPM()
	if pm == nil || pm.info.caps&(1<<(pmOpPrepareTree-1)) == 0 {
		return PreparedCacheTree{}, false, nil
	}
	op := uint32(pmOpPrepareTree)
	if loadProject != nil && pm.info.caps&(1<<(pmOpPrepareProjectTree-1)) != 0 {
		op = pmOpPrepareProjectTree
	}
	var output apBuf
	status, err := pm.invokePreparation(op, &output, loadProject, materialize, []byte(root), []byte(expected))
	if output.ptr != nil {
		defer pm.free(output)
	}
	if err != nil {
		return PreparedCacheTree{}, true, err
	}
	switch status {
	case pmUnsupported:
		return PreparedCacheTree{}, false, nil
	case pmPackageLayout:
		return PreparedCacheTree{InvalidLayout: true}, true, nil
	case pmOK, pmMismatch:
		if output.ptr != nil && output.len == uintptr(1+len(pmDigestPrefix)+64) {
			wire := unsafe.Slice(output.ptr, output.len)
			digest := string(wire[1:])
			mismatch := expected != "" && expected != digest
			if (wire[0] == 1 || wire[0] == 2) && validPMDigest(digest) && mismatch == (status == pmMismatch) {
				return PreparedCacheTree{Digest: digest, Mismatch: mismatch}, true, nil
			}
		}
		return PreparedCacheTree{}, true, fmt.Errorf("prepare package tree %s with libap_pm: invalid result", root)
	default:
		if output.ptr != nil && output.len != 0 {
			return PreparedCacheTree{}, true, fmt.Errorf("prepare package tree with libap_pm: %s", unsafe.Slice(output.ptr, output.len))
		}
		return PreparedCacheTree{}, true, fmt.Errorf("prepare package tree %s with libap_pm: status %d", root, status)
	}
}

func (pm *pmLibrary) invokePreparation(op uint32, output *apBuf, loadProject func() (string, string, string, error), materialize func() error, inputs ...[]byte) (int32, error) {
	if materialize != nil && pm.info.minor >= pmPackagePreparationABI {
		inputs = append(inputs, []byte("materialize-marketplace"))
	}
	status, err := pm.invoke(op, output, inputs...)
	if status == pmNeedsMarketplace && err == nil && output.ptr == nil && output.len == 0 {
		if materialize == nil {
			return pmUnsupported, nil
		}
		if err := materialize(); err != nil {
			return status, err
		}
		status, err = pm.invoke(op, output, inputs...)
	}
	if loadProject != nil && status == pmNeedsProjectManifest && err == nil && output.ptr == nil && output.len == 0 {
		name, version, description, loadErr := loadProject()
		if loadErr != nil {
			return status, loadErr
		}
		status, err = pm.invoke(op, output, append(inputs, []byte(name), []byte(version), []byte(description))...)
	}
	return status, err
}

// MaterializeMarketplace overlays validated relative provider directories in an empty scratch tree.
func MaterializeMarketplace(root, destination string, sources []string) (bool, error) {
	pm := enabledPM()
	if pm == nil || pm.info.caps&(1<<(pmOpMaterializeMarketplace-1)) == 0 {
		return false, nil
	}
	op := uint32(pmOpMaterializeMarketplace)
	if pm.info.caps&(1<<(pmOpMaterializeLinkedMarketplace-1)) != 0 {
		op = pmOpMaterializeLinkedMarketplace
	}
	if pm.info.caps&(1<<(pmOpMaterializeWindowsLinks-1)) != 0 {
		op = pmOpMaterializeWindowsLinks
	}
	var output apBuf
	inputs := [][]byte{[]byte(root), []byte(destination), []byte(strings.Join(sources, "\x00"))}
	status, err := pm.invoke(op, &output, inputs...)
	if op == pmOpMaterializeWindowsLinks && err == nil && status == pmUnsupported && output.ptr == nil && output.len == 0 {
		status, err = pm.invoke(pmOpMaterializeMarketplace, &output, inputs...)
	}
	if output.ptr != nil {
		defer pm.free(output)
	}
	if err != nil {
		return true, err
	}
	if output.ptr == nil && output.len == 0 {
		switch status {
		case pmOK:
			return true, nil
		case pmUnsupported:
			return false, nil
		}
	}
	if output.ptr != nil && output.len != 0 {
		return true, fmt.Errorf("materialize marketplace with libap_pm: %s", unsafe.Slice(output.ptr, output.len))
	}
	return true, fmt.Errorf("materialize marketplace %s with libap_pm: status %d", root, status)
}

// DecodeProjectLock decodes a writer-shaped lock into a fresh Go lock record.
// A false result defers to the authoritative TOML decoder and its diagnostics.
func DecodeProjectLock(data []byte, lock any) bool {
	return decodePMJSON(pmOpDecodeProjectLock, lock, data)
}

// DecodeLibraryLock keeps legacy tree hashes recorded in Library snapshots.
func DecodeLibraryLock(data []byte, lock any) bool {
	return decodePMJSON(pmOpDecodeProjectLock, lock, data, []byte("library-snapshot"))
}

// DecodeProjectManifest decodes project settings and package definitions.
func DecodeProjectManifest(data []byte, directoryName string, manifest any) bool {
	return decodePMJSON(pmOpDecodeProjectManifest, manifest, data, []byte(directoryName))
}

func ReadProjectManifest(data []byte, directoryName string, manifest any) (PMDocumentIssue, bool) {
	return readPMDocument(pmOpDecodeProjectManifest, manifest, data, []byte(directoryName), []byte("project-config-diagnostics"))
}

func ReadProjectLock(data []byte, dropLegacy bool, lock any) (PMDocumentIssue, bool) {
	mode := "library-snapshot-diagnostics"
	if dropLegacy {
		mode = "project-diagnostics"
	}
	return readPMDocument(pmOpDecodeProjectLock, lock, data, []byte(mode))
}

func readPMDocument(op uint32, value any, inputs ...[]byte) (PMDocumentIssue, bool) {
	var issue PMDocumentIssue
	pm := enabledPM()
	if pm == nil || pm.info.minor < pmPackagePreparationABI || pm.info.caps&(1<<(op-1)) == 0 {
		return issue, false
	}
	var output apBuf
	status, err := pm.invoke(op, &output, inputs...)
	if output.ptr != nil {
		defer pm.free(output)
	}
	if err != nil || output.ptr == nil || output.len == 0 {
		return issue, false
	}
	wire := unsafe.Slice(output.ptr, output.len)
	if status == pmOK {
		err := json.Unmarshal(wire, value)
		return issue, err == nil
	}
	if status == pmFailed {
		err := json.Unmarshal(wire, &issue)
		return issue, err == nil && issue.Code != ""
	}
	return issue, false
}

func decodePMJSON(op uint32, value any, inputs ...[]byte) bool {
	pm := enabledPM()
	if pm == nil || pm.info.caps&(1<<(op-1)) == 0 {
		return false
	}
	if op == pmOpDecodeProjectLock && len(inputs) == 2 && pm.info.minor < pmByteFieldsABI {
		return false
	}
	if op == pmOpDecodeProjectManifest && pm.info.minor >= pmProjectDocumentsABI {
		inputs = append(inputs, []byte("project-config"))
	}
	var output apBuf
	status, err := pm.invoke(op, &output, inputs...)
	if output.ptr != nil {
		defer pm.free(output)
	}
	return err == nil && status == pmOK && output.ptr != nil && output.len != 0 &&
		json.Unmarshal(unsafe.Slice(output.ptr, output.len), value) == nil
}

// CheckLockPins checks decoded pins in lock order. Package -1 means acceptance.
func CheckLockPins(count int, pins iter.Seq[LockPin]) (LockPinDecision, bool) {
	pm := enabledPM()
	if pm == nil || pm.info.caps&(1<<(pmOpLockPins-1)) == 0 {
		return LockPinDecision{}, false
	}
	const estimatedPinBytes = 384
	input := make([]byte, 1, 1+min(count, 1024)*estimatedPinBytes)
	sized := pm.info.minor >= pmPackagePreparationABI
	if sized {
		input[0] = 2
	}
	for pin := range pins {
		present := byte('0')
		if pin.ContentHash != "" {
			present = '1'
		}
		if sized {
			if uint64(len(pin.Module))+1 > uint64(^uint32(0)) {
				return LockPinDecision{}, false
			}
			input = binary.LittleEndian.AppendUint32(input, uint32(len(pin.Module)+1))
			input = append(input, present)
			input = append(input, pin.Module...)
		} else {
			input = appendPMField(append(input, present), pin.Module, false)
			if input == nil {
				return LockPinDecision{}, false
			}
		}
		for _, field := range [...]string{pin.Kind, pin.URL, pin.Owner, pin.Repo, pin.Path, pin.Commit, pin.CacheKey, pin.ContentHash} {
			input = appendPMField(input, field, sized)
			if input == nil {
				return LockPinDecision{}, false
			}
		}
	}
	var output apBuf
	status, err := pm.invoke(pmOpLockPins, &output, input)
	if output.ptr != nil {
		defer pm.free(output)
	}
	if err != nil || status != pmOK || output.ptr == nil || output.len != 9 && output.len != 73 {
		return LockPinDecision{}, false
	}
	wire := unsafe.Slice(output.ptr, output.len)
	index := binary.LittleEndian.Uint64(wire[1:9])
	switch wire[0] {
	case 0:
		return LockPinDecision{Package: -1}, len(wire) == 9 && index == 0
	case 1:
		if index < uint64(count) && len(wire) == 9 {
			return LockPinDecision{Package: int(index), Missing: true}, true
		}
	case 2:
		if index < uint64(count) && len(wire) == 73 {
			return LockPinDecision{Package: int(index), Expected: string(wire[9:])}, true
		}
	}
	return LockPinDecision{}, false
}

// ManifestStubs returns the normalized Claude/Codex and Cursor manifest bytes.
func ManifestStubs(source []byte) (plain, cursor []byte, ok bool) {
	return manifestStubs(pmOpManifestStubs, source)
}

// ProjectManifestStubs projects validated project metadata into the three vendor layouts.
func ProjectManifestStubs(name, version, description string) (plain, cursor []byte, ok bool) {
	return manifestStubs(pmOpProjectManifestStubs, []byte(name), []byte(version), []byte(description))
}

func manifestStubs(op uint32, inputs ...[]byte) (plain, cursor []byte, ok bool) {
	pm := enabledPM()
	if pm == nil {
		return nil, nil, false
	}
	var output apBuf
	status, err := pm.invoke(op, &output, inputs...)
	if output.ptr != nil {
		defer pm.free(output)
	}
	if err != nil || status != pmOK || output.ptr == nil {
		return nil, nil, false
	}
	plain, cursor, found := bytes.Cut(unsafe.Slice(output.ptr, output.len), []byte{0})
	if !found || len(plain) == 0 || len(cursor) == 0 || bytes.IndexByte(cursor, 0) >= 0 {
		return nil, nil, false
	}
	return bytes.Clone(plain), bytes.Clone(cursor), true
}

// VerifyPackage reports whether the library reached a match or mismatch.
func VerifyPackage(root, expected string) (checked, matched bool) {
	pm := processPM()
	if pm == nil || runtime.GOOS == "windows" && pm.info.caps&pmWindowsExecutableStream == 0 {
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
	pm := enabledPM()
	if pm == nil {
		return false, false
	}
	if filepath.VolumeName(target) != "" {
		return false, true
	}
	status, err := pm.invoke(pmOpArchiveLink, nil, []byte(parent), []byte(target))
	return status == pmOK && err == nil, err == nil && (status == pmOK || status == pmMismatch)
}

// ArchiveEntry plans the action for a decoded entry with a validated output path.
func ArchiveEntry(flags byte, parent, target string) (ArchiveAction, bool) {
	pm := enabledPM()
	if pm == nil {
		return 0, false
	}
	if filepath.VolumeName(target) != "" {
		flags &^= ArchiveIsSymlink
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

// PeerArchiveEntry validates a decoded peer tar header.
func PeerArchiveEntry(kind byte, name, target string) (PeerArchiveAction, error) {
	pm := processPM()
	if pm == nil || pm.info.caps&(1<<(pmOpPeerArchiveEntry-1)) == 0 {
		return 0, fmt.Errorf("classify peer archive entry: a compatible libap_pm is required")
	}
	if !filepath.IsLocal(filepath.FromSlash(name)) {
		return PeerArchiveInvalidPath, nil
	}
	action, ok := pm.decision(pmOpPeerArchiveEntry, append([]byte{kind}, name...), []byte(target))
	if !ok || action > byte(PeerArchiveUnsupported) {
		return 0, fmt.Errorf("classify peer archive entry %q: invalid libap_pm decision", name)
	}
	if PeerArchiveAction(action) == PeerArchiveSymlink && filepath.VolumeName(target) != "" {
		return PeerArchiveInvalidLink, nil
	}
	return PeerArchiveAction(action), nil
}

// ArchiveHeader selects and classifies a tar member. ArchiveSkip means the member
// is outside the selected package.
func ArchiveHeader(flags byte, name, prefix, target string) (string, ArchiveAction, error) {
	pm := processPM()
	if pm == nil || pm.info.caps&(1<<(pmOpArchiveHeader-1)) == 0 {
		return "", 0, fmt.Errorf("plan archive entry: a compatible libap_pm is required")
	}
	if filepath.VolumeName(target) != "" {
		flags &^= ArchiveIsSymlink
	}
	name = strings.TrimPrefix(strings.ReplaceAll(name, "\\", "/"), "./")
	if strings.HasPrefix(name, "./") {
		// The repository wrapper is opaque to the package path selection.
		name = "repo" + name[1:]
	}
	var output apBuf
	status, err := pm.invoke(pmOpArchiveHeader, &output, append([]byte{flags}, name...), []byte(prefix), []byte(target))
	if output.ptr != nil {
		defer pm.free(output)
	}
	if err != nil {
		return "", 0, err
	}
	if status == pmUnsupported {
		return "", 0, fmt.Errorf("unsafe path in archive entry (path traversal): %s", name)
	}
	if status != pmOK || output.ptr == nil || output.len != 9 {
		return "", 0, fmt.Errorf("plan archive entry %s: invalid libap_pm decision", name)
	}
	wire := unsafe.Slice(output.ptr, 9)
	action, offset := ArchiveAction(wire[0]), binary.LittleEndian.Uint64(wire[1:])
	switch action {
	case ArchiveSkip:
		if offset == 0 {
			return "", action, nil
		}
	case ArchiveFile, ArchiveFile | ArchiveExecutable, ArchiveDirectory, ArchiveSymlink, ArchiveSymlink | ArchiveExecutable:
		name = strings.TrimSuffix(name, "/")
		if offset > 0 && offset < uint64(len(name)) && name[offset-1] == '/' {
			return name[offset:], action, nil
		}
	}
	return "", 0, fmt.Errorf("plan archive entry %s: invalid libap_pm decision", name)
}

// StageFiles lists a regular package tree. Go handles links and walk errors.
func StageFiles(root string) ([]string, bool) {
	pm := enabledPM()
	if pm == nil || runtime.GOOS == "windows" && pm.info.caps&pmWindowsStageFiles == 0 {
		return nil, false
	}
	files, ok := pm.list(pmOpStageFiles, []byte(root))
	if !ok {
		return nil, false
	}
	for _, file := range files {
		local := filepath.FromSlash(file)
		if !filepath.IsLocal(local) || filepath.ToSlash(filepath.Clean(local)) != file {
			return nil, false
		}
	}
	return files, true
}

// PackageInventory describes native file and warning records. An optional
// source and virtual prefix enumerate one declared component instead.
func PackageInventory(root, mode string, component ...string) ([]string, error) {
	pm := processPM()
	if pm == nil || pm.info.minor < pmByteFieldsABI {
		return nil, fmt.Errorf("list package %s: libap_pm ABI 1.31 or newer is required", root)
	}
	inputs := [][]byte{[]byte(root), []byte(mode)}
	for _, field := range component {
		inputs = append(inputs, []byte(field))
	}
	var output apBuf
	status, err := pm.invoke(pmOpStageFiles, &output, inputs...)
	if output.ptr != nil {
		defer pm.free(output)
	}
	if err != nil {
		return nil, err
	}
	if status != pmOK || output.ptr == nil {
		if output.ptr != nil && output.len != 0 {
			return nil, fmt.Errorf("list package %s: %s", root, unsafe.Slice(output.ptr, output.len))
		}
		return nil, fmt.Errorf("list package %s: libap_pm status %d", root, status)
	}
	if output.len == 0 {
		return nil, nil
	}
	wire := string(unsafe.Slice(output.ptr, output.len))
	fields, ok := strings.CutSuffix(wire, "\x00")
	if !ok {
		return nil, fmt.Errorf("list package %s: invalid libap_pm result", root)
	}
	return strings.Split(fields, "\x00"), nil
}

// StageSnapshot returns the Go metadata fingerprint and regular-file listing
// from one walk. A nil listing leaves link discovery to the staging planner.
func StageSnapshot(root string) (string, []string, error) {
	pm := processPM()
	if pm == nil || pm.info.minor < pmProjectDocumentsABI {
		return "", nil, fmt.Errorf("snapshot package tree %s: libap_pm ABI 1.30 or newer is required", root)
	}
	records, ok := pm.list(pmOpStageSnapshot, []byte(root), []byte("metadata"))
	if !ok {
		// Package consumers may use a link to the current cache directory.
		if resolved, err := filepath.EvalSymlinks(root); err == nil && resolved != root {
			records, ok = pm.list(pmOpStageSnapshot, []byte(resolved), []byte("metadata"))
		}
	}
	if !ok || len(records) == 0 || len(records[0]) != 64 {
		return "", nil, fmt.Errorf("snapshot package tree %s: invalid PM snapshot", root)
	}
	if len(records) == 1 {
		return records[0], nil, nil
	}
	for _, file := range records[1:] {
		local := filepath.FromSlash(file)
		if !filepath.IsLocal(local) || filepath.ToSlash(filepath.Clean(local)) != file {
			return "", nil, fmt.Errorf("snapshot package tree %s: invalid PM path %q", root, file)
		}
	}
	return records[0], records[1:], nil
}

// ClassifyStageFiles plans source handling before Go opens or renders the files.
func ClassifyStageFiles(paths iter.Seq[string], bareSkill string) ([]StageFileClass, error) {
	pm := processPM()
	if pm == nil || pm.info.minor < pmProjectDocumentsABI {
		return nil, fmt.Errorf("classify staging paths: libap_pm ABI 1.30 or newer is required")
	}
	var input strings.Builder
	count := 0
	for path := range paths {
		if path == "" || strings.ContainsRune(path, 0) || filepath.ToSlash(filepath.Clean(filepath.FromSlash(path))) != path {
			return nil, fmt.Errorf("classify staging paths: invalid path %q", path)
		}
		input.WriteString(path)
		input.WriteByte(0)
		count++
	}
	if count == 0 {
		return nil, nil
	}
	output, ok := pm.list(pmOpStageClassify, []byte(input.String()), []byte(bareSkill))
	if !ok || len(output) != count {
		return nil, fmt.Errorf("classify staging paths: invalid libap_pm classification")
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
			return nil, fmt.Errorf("classify staging paths: invalid libap_pm classification")
		}
	}
	return classes, nil
}

// StageOverlay returns the disable and shadow decisions in input order.
func StageOverlay(count int, packages iter.Seq[StagePackage], disabled []string) ([]byte, bool) {
	pm := enabledPM()
	if pm == nil || pm.info.caps&(1<<(pmOpStageOverlay-1)) == 0 {
		return nil, false
	}
	records := make([]byte, 0, min(count, 1024)*128)
	var keys []byte
	sized := pm.info.minor >= pmPackagePreparationABI
	for pkg := range packages {
		records = append(records, pkg.Kind)
		for _, field := range [...]string{pkg.Key, pkg.Owner, pkg.Repo, pkg.Commit, pkg.Path} {
			records = appendPMField(records, field, sized)
			if records == nil {
				return nil, false
			}
		}
	}
	for _, key := range disabled {
		keys = appendPMField(keys, key, sized)
		if keys == nil {
			return nil, false
		}
	}
	var output apBuf
	inputs := [][]byte{records, keys}
	if sized {
		inputs = append(inputs, []byte("sized"))
	}
	status, err := pm.invoke(pmOpStageOverlay, &output, inputs...)
	if output.ptr != nil {
		defer pm.free(output)
	}
	if err != nil || status != pmOK || output.ptr == nil || output.len != uintptr(count) {
		return nil, false
	}
	flags := unsafe.Slice(output.ptr, output.len)
	for _, flag := range flags {
		if flag & ^(StagePackageDisabled|StagePackageShadowed|StagePackageDisabledShort) != 0 {
			return nil, false
		}
	}
	return bytes.Clone(flags), true
}

func appendPMField(buffer []byte, field string, sized bool) []byte {
	if sized {
		if uint64(len(field)) > uint64(^uint32(0)) {
			return nil
		}
		return append(binary.LittleEndian.AppendUint32(buffer, uint32(len(field))), field...)
	}
	if strings.IndexByte(field, 0) >= 0 {
		return nil
	}
	return append(append(buffer, field...), 0)
}

// ResolveCandidate returns the highest eligible version's index, or -1 for no
// eligible versions. Equal versions retain feed order.
func ResolveCandidate(count int, eligible iter.Seq[ResolveVersion]) (int, bool) {
	pm := processPM()
	if pm == nil || pm.info.caps&(1<<(pmOpResolveCandidate-1)) == 0 {
		return -1, false
	}
	var input []byte
	for candidate := range eligible {
		if input == nil {
			input = make([]byte, 0, min(count, 1024)*33)
		}
		input = binary.LittleEndian.AppendUint64(input, uint64(candidate.Index))
		input = binary.LittleEndian.AppendUint64(input, candidate.Major)
		input = binary.LittleEndian.AppendUint64(input, candidate.Minor)
		input = binary.LittleEndian.AppendUint64(input, candidate.Patch)
		input = append(input, candidate.Prerelease...)
		input = append(input, 0)
	}
	var output apBuf
	status, err := pm.invoke(pmOpResolveCandidate, &output, input, []byte("first-on-tie"))
	if output.ptr != nil {
		defer pm.free(output)
	}
	if err != nil || status != pmOK || output.ptr == nil || output.len != 8 {
		return -1, false
	}
	index := binary.LittleEndian.Uint64(unsafe.Slice(output.ptr, 8))
	if index == ^uint64(0) {
		return -1, true
	}
	if index > uint64(^uint(0)>>1) {
		return -1, false
	}
	return int(index), true
}

// ResolveWave removes duplicate pending modules in first-seen order.
func ResolveWave(pending iter.Seq[string]) ([]string, bool) {
	pm := processPM()
	if pm == nil {
		return nil, false
	}
	var wire []byte
	for module := range pending {
		if uint64(len(module)) > uint64(^uint32(0)) {
			return nil, false
		}
		wire = binary.LittleEndian.AppendUint32(wire, uint32(len(module)))
		wire = append(wire, module...)
	}
	return pm.sizedList(pmOpResolveWave, wire)
}

func ResolveEdge(flags byte, exact, current string) (ResolveEdgeAction, bool) {
	pm := processPM()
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
	var openStatus int32
	if pm.sharedHandle != nil {
		handle, openStatus = pm.sharedHandle()
	} else {
		openStatus = pm.open(&handle)
		if openStatus == pmOK {
			defer pm.close(handle)
		}
	}
	switch openStatus {
	case pmUnsupported:
		return openStatus, nil
	case pmOK:
	default:
		return openStatus, fmt.Errorf("open libap_pm: status %d", openStatus)
	}

	var small [3]apBuf
	buffers := small[:]
	if len(inputs) > len(small) {
		buffers = make([]apBuf, len(inputs))
	}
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
	case pmOK:
		if output.ptr != nil && output.len == uintptr(len(pmDigestPrefix)+64) {
			digest := string(unsafe.Slice(output.ptr, output.len))
			if validPMDigest(digest) {
				return digest, nil
			}
		}
		return "", fmt.Errorf("hash package tree %s with libap_pm: invalid digest", root)
	default:
		return "", fmt.Errorf("hash package tree %s with libap_pm: status %d", root, status)
	}
}

func validPMDigest(digest string) bool {
	return len(digest) == len(pmDigestPrefix)+64 && strings.HasPrefix(digest, pmDigestPrefix) &&
		strings.IndexFunc(digest[len(pmDigestPrefix):], func(r rune) bool { return (r < '0' || r > '9') && (r < 'a' || r > 'f') }) < 0
}

func findPM() *pmLibrary {
	var pm *pmLibrary
	tryCurrent := func(path string) bool {
		loaded, err := loadPM(path)
		if err != nil {
			return false
		}
		if loaded.info.minor < pmByteFieldsABI {
			loaded.unload()
			return false
		}
		pm = loaded
		return true
	}
	if override := os.Getenv("AGENTPACK_LIB_PM"); override != "" {
		path, err := filepath.Abs(override)
		if err == nil {
			tryCurrent(path)
		}
		return pm
	}
	FindInstalledLibrary("pm", pmABIMajor, tryCurrent)
	return pm
}

func loadPM(path string) (*pmLibrary, error) {
	lookup, unload, err := openLibrary(path)
	if err != nil {
		return nil, err
	}
	pm := &pmLibrary{unload: unload}
	abiSymbol, err := lookup("ap_pm_abi")
	if err != nil {
		unload()
		return nil, err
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
		addr, err := lookup("ap_pm_" + symbol.name)
		if err != nil {
			unload()
			return nil, err
		}
		purego.RegisterFunc(symbol.bind, addr)
	}
	if pm.info.caps&pmConcurrentHandle != 0 {
		var handle uintptr
		pm.sharedHandle = sync.OnceValues(func() (uintptr, int32) {
			var opened uintptr
			status := pm.open(&opened)
			if status == pmOK {
				handle = opened
			}
			return opened, status
		})
		pm.unload = func() {
			if handle != 0 {
				pm.close(handle)
			}
			unload()
		}
	}
	return pm, nil
}

// GitRemoteRef resolves a ref from host-provided git protocol output.
// A handled empty result means no valid ref matched.
func GitRemoteRef(listing, name string) (string, bool) {
	return pmGitText(pmOpGitRef, 40, []byte(listing), []byte(name))
}

// GitHubPackageCacheKey computes the key of a GitHub package at a pinned commit.
func GitHubPackageCacheKey(owner, repo, path, commit string) (string, bool) {
	return pmGitText(pmOpGitHubCacheKey, 64, []byte(owner), []byte(repo), []byte(path), []byte(commit))
}

func pmGitText(op uint32, size uintptr, inputs ...[]byte) (string, bool) {
	pm := processPM()
	if pm == nil {
		return "", false
	}
	var output apBuf
	status, err := pm.invoke(op, &output, inputs...)
	if output.ptr != nil {
		defer pm.free(output)
	}
	if err != nil || status != pmOK {
		return "", false
	}
	if output.ptr == nil && output.len == 0 && op == pmOpGitRef {
		return "", true
	}
	if output.ptr == nil || output.len != size {
		return "", false
	}
	return string(unsafe.Slice(output.ptr, output.len)), true
}

// GitRemoteTags returns alternating names and hashes from host-provided refs.
func GitRemoteTags(listing string) ([]string, bool) {
	pm := processPM()
	if pm == nil {
		return nil, false
	}
	fields, ok := pm.sizedList(pmOpGitTags, []byte(listing))
	return fields, ok && len(fields)%2 == 0
}

func (pm *pmLibrary) sizedList(op uint32, input []byte) ([]string, bool) {
	var output apBuf
	status, err := pm.invoke(op, &output, input, []byte("sized"))
	if output.ptr != nil {
		defer pm.free(output)
	}
	if err != nil || status != pmOK || output.ptr == nil {
		return nil, false
	}
	wire := string(unsafe.Slice(output.ptr, output.len))
	var fields []string
	for wire != "" {
		if len(wire) < 4 {
			return nil, false
		}
		size := int(binary.LittleEndian.Uint32([]byte(wire[:4])))
		wire = wire[4:]
		if size > len(wire) {
			return nil, false
		}
		fields = append(fields, wire[:size])
		wire = wire[size:]
	}
	return fields, true
}

// StagedManifest renders a snapshot from sorted, NUL-separated target/root pairs.
func StagedManifest(projectAgents string, roots []byte, hash bool) ([]byte, error) {
	pm := processPM()
	if pm == nil || pm.info.minor < pmProjectDocumentsABI {
		return nil, fmt.Errorf("read staged manifest: libap_pm ABI 1.30 or newer is required")
	}
	inputs := [][]byte{[]byte(projectAgents), roots}
	if !hash {
		inputs = append(inputs, []byte("metadata"))
	}
	var output apBuf
	status, err := pm.invoke(pmOpStagedManifest, &output, inputs...)
	if output.ptr != nil {
		defer pm.free(output)
	}
	if err != nil {
		return nil, err
	}
	if status != pmOK || output.ptr == nil || output.len == 0 {
		return nil, fmt.Errorf("read staged manifest for %s: libap_pm status %d", projectAgents, status)
	}
	return bytes.Clone(unsafe.Slice(output.ptr, output.len)), nil
}

// CopyStageSeed copies selected configuration entries into staging.
func CopyStageSeed(source, destination string, entries []string) error {
	if len(entries) == 0 {
		return nil
	}
	pm := processPM()
	if pm == nil || pm.info.minor < pmProjectDocumentsABI {
		return fmt.Errorf("stage configuration from %s: libap_pm ABI 1.30 or newer is required", source)
	}
	for _, entry := range entries {
		if strings.IndexByte(entry, 0) >= 0 {
			return fmt.Errorf("stage configuration from %s: invalid entry %q", source, entry)
		}
	}
	source, err := filepath.Abs(source)
	if err != nil {
		return err
	}
	destination, err = filepath.Abs(destination)
	if err != nil {
		return err
	}
	var output apBuf
	status, err := pm.invoke(pmOpStageSeed, &output, []byte(source), []byte(destination), []byte(strings.Join(entries, "\x00")))
	if output.ptr != nil {
		defer pm.free(output)
	}
	if err != nil || status == pmOK {
		return err
	}
	if output.ptr != nil && output.len != 0 {
		return fmt.Errorf("stage configuration from %s: %s", source, unsafe.Slice(output.ptr, output.len))
	}
	return fmt.Errorf("stage configuration from %s: libap_pm status %d", source, status)
}

// ArchivePackageRoot selects the first marked directory, or len(directories)
// when the batch contains no package marker.
func ArchivePackageRoot(directories, names []string) (int, bool) {
	pm := enabledPM()
	if pm == nil || pm.info.caps&(1<<(pmOpArchivePackageRoot-1)) == 0 {
		return 0, false
	}
	encode := func(records []string) []byte {
		size := 0
		for _, record := range records {
			if strings.IndexByte(record, 0) >= 0 {
				return nil
			}
			size += len(record) + 1
		}
		packed := make([]byte, 0, size)
		for _, record := range records {
			packed = append(packed, record...)
			packed = append(packed, 0)
		}
		return packed
	}
	roots, entries := encode(directories), encode(names)
	if roots == nil || entries == nil {
		return 0, false
	}
	var output apBuf
	status, err := pm.invoke(pmOpArchivePackageRoot, &output, roots, entries)
	if output.ptr != nil {
		defer pm.free(output)
	}
	if err != nil || status != pmOK || output.ptr == nil || output.len != 8 {
		return 0, false
	}
	index := binary.LittleEndian.Uint64(unsafe.Slice(output.ptr, 8))
	return int(index), index <= uint64(len(directories))
}
