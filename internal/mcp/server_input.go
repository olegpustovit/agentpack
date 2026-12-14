package mcp

// ServerInput is what `agentpack mcp add` takes: a Command with Args, or a URL with a Type.
type ServerInput struct {
	Name    string   `json:"name"`
	Command string   `json:"command,omitempty"`
	Args    []string `json:"args,omitempty"`
	Cwd     *string  `json:"cwd,omitempty"`
	URL     string   `json:"url,omitempty"`
	Type    string   `json:"type,omitempty"`
}
