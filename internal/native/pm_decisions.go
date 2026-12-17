package native

// PreparedCacheTree reports the result of native cache preparation.
type PreparedCacheTree struct {
	Digest        string
	InvalidLayout bool
	Mismatch      bool
}

// LockPin carries effective package fields after lock parsing.
type LockPin struct {
	Module, Kind, URL, Owner, Repo, Path, Commit, CacheKey, ContentHash string
}

type LockPinDecision struct {
	Package  int
	Missing  bool
	Expected string
}

// ResolveVersion carries a validated, eligible version and its input index.
type ResolveVersion struct {
	Index               int
	Major, Minor, Patch uint64
	Prerelease          string
}

// ResolveEdgeAction describes how a newly discovered dependency changes the queue.
type ResolveEdgeAction byte

const (
	ResolveKeep ResolveEdgeAction = iota
	ResolveEnqueue
	ResolveRepin
	ResolveConflict
)

const (
	ResolveWasQueued byte = 1 << iota
	ResolveWasResolved
	ResolveWasExact
)

// ArchiveAction describes the write for a selected archive entry.
type ArchiveAction byte

type PeerArchiveAction byte

const (
	PeerArchiveInvalidPath PeerArchiveAction = iota
	PeerArchiveDirectory
	PeerArchiveFile
	PeerArchiveSymlink
	PeerArchiveInvalidLink
	PeerArchiveUnsupported
)

const (
	ArchiveSkip ArchiveAction = iota
	ArchiveDirectory
	ArchiveFile
	ArchiveSymlink
	ArchiveExecutable
)

const (
	ArchiveBelowLink byte = 1 << iota
	ArchiveIsDirectory
	ArchiveIsSymlink
	ArchiveIsExecutable
)

// StageFileClass selects markdown parsing or a verbatim skill support copy.
type StageFileClass struct {
	Markdown    bool
	SupportPath string
}

const (
	StagePackageDisabled byte = 1 << iota
	StagePackageShadowed
	StagePackageDisabledShort
)

// StagePackage carries the locked identity used to select overlay packages.
type StagePackage struct {
	Kind                           byte // p plugin, s skill, o other
	Key, Owner, Repo, Commit, Path string
}
