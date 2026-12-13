package acp

import "context"

type acceptedKey struct{}

// WithAccepted returns a context whose prompt implementation calls accept once the prompt is durably sent.
func WithAccepted(ctx context.Context, accept func()) context.Context {
	return context.WithValue(ctx, acceptedKey{}, accept)
}

// Accepted reports that the prompt carried by ctx was logged and is being sent to the agent.
func Accepted(ctx context.Context) {
	if accept, ok := ctx.Value(acceptedKey{}).(func()); ok {
		accept()
	}
}

// PromptImage references an attachment blob stored under the worker session directory.
type PromptImage struct {
	Sha           string
	Name          string
	Mime          string
	Kind          string
	Width, Height int
}

// PromptResourceLink references a stored file that an agent can read by URI.
type PromptResourceLink struct {
	Sha  string
	Name string
}

// PromptInput is a user message sent to the agent.
type PromptInput struct {
	QueueID      string
	Text         string
	Image        *PromptImage
	Images       []PromptImage
	ResourceLink *PromptResourceLink
	From         *PromptFrom
	// Goal marks a command the gateway sent for Set/Update/Clear/pause, so the thread skips the bubble.
	Goal bool
	// Mentions are the Crew agents the person named with @Name; the gateway resolves them.
	Mentions []PromptMention
}

// PromptMention is a Crew agent a person's prompt names, so the agent learns how to reach it.
type PromptMention struct {
	ID   string `json:"id"`
	Name string `json:"name"`
}

// PromptFrom names the chat whose agent sent a prompt. A person's prompt has no sender chat.
type PromptFrom struct {
	Session string `json:"session"`
	Node    string `json:"node,omitempty"`
	Name    string `json:"name,omitempty"`
	Agent   string `json:"agent,omitempty"`
	Task    string `json:"task,omitempty"`
	Kind    string `json:"kind"`            // ask, reply or start
	State   string `json:"state,omitempty"` // a reply's task state
}
