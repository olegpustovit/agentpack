package crew

import (
	"context"
	"slices"
	"strings"

	"github.com/olegpustovit/agentpack/internal/acp"
	runtimecrew "github.com/olegpustovit/agentpack/internal/crew"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/obs"
	"github.com/olegpustovit/agentpack/internal/session"
	"github.com/olegpustovit/agentpack/internal/state"
)

// PromptMentions resolves the Crew agents a person's own prompt names with @Name. Agents' messages,
// Crew turn chats and other accounts get none: only the owner's words let a chat tell_agent.
func PromptMentions(ctx context.Context, store *state.Store, actor session.Actor, info session.SessionInfo, text string) []acp.PromptMention {
	owner := info.StartedBy
	if !strings.Contains(text, "@") || !actor.CanStartNewFolder() || network.PromptFromContext(ctx) != nil || owner == nil ||
		!owner.HasAccount() || !actor.SameAccount(*owner) || info.Transport != "acp" || info.CrewLink != nil {
		return nil
	}
	if isOwner, err := store.CrewOwner(ctx, actor.Incarnation); err != nil || !isOwner {
		return nil
	}
	agents, err := store.CrewAgents(ctx, actor.Incarnation)
	if err != nil {
		obs.From(ctx).Fail(err)
		return nil
	}
	agents = slices.DeleteFunc(agents, func(agent state.CrewAgent) bool { return agent.RetiredAt != 0 })
	names := make([]string, len(agents))
	for i, agent := range agents {
		names[i] = agent.Name
	}
	var out []acp.PromptMention
	for _, i := range runtimecrew.Mentioned(text, names) {
		out = append(out, acp.PromptMention{ID: agents[i].ID, Name: agents[i].Name})
	}
	return out
}
