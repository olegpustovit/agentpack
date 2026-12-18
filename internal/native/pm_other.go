//go:build (!linux && !darwin && !windows) || (!amd64 && !arm64)

package native

import (
	"context"
	"errors"
	"iter"
)

func UpgradeLibrary(context.Context, string, string) error {
	return errors.New("native library releases are unavailable for this platform")
}

func TreeDigest(string) (string, error) {
	return "", errors.New("libap_pm is unavailable for this platform")
}

func PrepareCacheTree(string, string, func() (string, string, string, error), func() error) (PreparedCacheTree, bool, error) {
	return PreparedCacheTree{}, false, nil
}

func NormalizeCacheTree(string, func() (string, string, string, error), func() error) (bool, error) {
	return false, nil
}

func PeerArchiveEntry(byte, string, string) (PeerArchiveAction, error) {
	return 0, errors.New("libap_pm unavailable")
}

func MaterializeMarketplace(string, string, []string) (bool, error) { return false, nil }

func DecodeProjectLock([]byte, any) bool { return false }

func DecodeLibraryLock([]byte, any) bool { return false }

func ReadProjectLock([]byte, bool, any) (PMDocumentIssue, bool) { return PMDocumentIssue{}, false }

func ReadProjectManifest([]byte, string, any) (PMDocumentIssue, bool) {
	return PMDocumentIssue{}, false
}

func DecodeProjectManifest([]byte, string, any) bool { return false }

func CheckLockPins(int, iter.Seq[LockPin]) (LockPinDecision, bool) { return LockPinDecision{}, false }

func ManifestStubs([]byte) ([]byte, []byte, bool) { return nil, nil, false }

func ProjectManifestStubs(string, string, string) ([]byte, []byte, bool) { return nil, nil, false }

func VerifyPackage(string, string) (bool, bool) { return false, false }

func StageFiles(string) ([]string, bool) { return nil, false }

func ArchiveLink(string, string) (bool, bool) { return false, false }

func ArchiveHeader(byte, string, string, string) (string, ArchiveAction, error) {
	return "", 0, errors.New("libap_pm unavailable")
}

func ArchivePackageRoot([]string, []string) (int, bool) { return 0, false }

func ResolveCandidate(int, iter.Seq[ResolveVersion]) (int, bool) { return -1, false }

func ResolveWave(iter.Seq[string]) ([]string, bool) { return nil, false }

func ResolveEdge(byte, string, string) (ResolveEdgeAction, bool) { return 0, false }

func PackageInventory(string, string, ...string) ([]string, error) {
	return nil, errors.New("package inventory requires libap_pm")
}

func ArchiveEntry(byte, string, string) (ArchiveAction, bool) { return 0, false }

func ClassifyStageFiles(iter.Seq[string], string) ([]StageFileClass, error) {
	return nil, errors.New("libap_pm unavailable")
}

func StageOverlay(int, iter.Seq[StagePackage], []string) ([]byte, bool) { return nil, false }

func StageSnapshot(string) (string, []string, error) {
	return "", nil, errors.New("libap_pm unavailable")
}

func GitRemoteRef(string, string) (string, bool) { return "", false }

func GitHubPackageCacheKey(string, string, string, string) (string, bool) { return "", false }

func GitRemoteTags(string) ([]string, bool) { return nil, false }

func StagedManifest(string, []byte, bool) ([]byte, error) {
	return nil, errors.New("libap_pm unavailable")
}

func CopyStageSeed(string, string, []string) error { return errors.New("libap_pm unavailable") }
