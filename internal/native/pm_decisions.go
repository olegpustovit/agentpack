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
