package native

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
