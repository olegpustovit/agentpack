package network

// ExecRequest is one code-mode shell command. Cell names the execute cell that ran it.
type ExecRequest struct {
	Cmd       string `json:"cmd"`
	Cwd       string `json:"cwd,omitempty"`
	TimeoutMS int    `json:"timeout_ms,omitempty"`
	Node      string `json:"node,omitempty"`
	Cell      string `json:"cell,omitempty"`
}

// ExecResult is a finished command: stdout and stderr interleaved, as a terminal shows them.
type ExecResult struct {
	ExitCode  int    `json:"exit_code"`
	Output    string `json:"output"`
	Truncated bool   `json:"truncated"`
}
