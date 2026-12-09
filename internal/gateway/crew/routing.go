package crew

import (
	"context"
	"encoding/json"
	"errors"
	"os"
	"slices"
	"strings"
	"time"

	runtimecrew "github.com/olegpustovit/agentpack/internal/crew"
	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/state"
)

const chainLimit = 4

type postInput struct {
	OpID    string              `json:"op_id"`
	Text    string              `json:"text"`
	Images  []runtimecrew.Image `json:"images"`
	To      []string            `json:"to"`
	ReplyTo int64               `json:"reply_to"`
}

type postResult struct {
	Item itemResponse  `json:"item"`
	Turn *turnResponse `json:"turn,omitempty"`
}

func routed(item state.CrewItem, turn state.CrewTurn) postResult {
	out := postResult{Item: showItem(item)}
	if turn.ID != "" {
		v := showTurn(turn)
		out.Turn = &v
	}
	return out
}

func itemText(i state.CrewItem) string {
	var fields struct{ Text, Question, Objective, Value string }
	_ = json.Unmarshal(i.Body, &fields)
	for _, v := range []string{fields.Text, fields.Question, fields.Objective, fields.Value} {
		if v != "" {
			return v
		}
	}
	return ""
}

func routeAgent(to []string, reply state.CrewItem, open []state.CrewItem, lead string) (string, error) {
	if len(to) > 1 {
		return "", state.ErrCrewInvalid
	}
	if len(to) == 1 {
		return to[0], nil
	}
	if reply.AuthorKind == "agent" {
		return reply.AuthorID, nil
	}
	if len(open) > 0 {
		return open[0].AuthorID, nil
	}
	return lead, nil
}

func (s *Service) post(ctx context.Context, account, thread string, in postInput) (postResult, error) {
	if strings.TrimSpace(in.Text) == "" && len(in.Images) == 0 || len(in.Text) > 64<<10 || !validOwnerOp(in.OpID) || in.ReplyTo < 0 || len(in.Images) > network.MaxPromptImages {
		return postResult{}, state.ErrCrewInvalid
	}
	for i, image := range in.Images {
		sha, err := network.ValidateBlobSHA(image.Sha)
		if err != nil || image.Width < 0 || image.Height < 0 || len(image.Mime) > 128 {
			return postResult{}, state.ErrCrewInvalid
		}
		// Uploaded to this thread first, so the turn can hand it to the agent's chat.
		if _, err := os.Stat(network.BlobPath(runtimecrew.ThreadBlobDir(s.Home, thread), sha)); err != nil {
			return postResult{}, state.ErrCrewInvalid
		}
		in.Images[i] = runtimecrew.Image{Sha: sha, Name: network.SanitizePromptImageName(image.Name), Mime: image.Mime, Width: image.Width, Height: image.Height}
	}
	body := map[string]any{"text": in.Text}
	if len(in.Images) > 0 {
		body["images"] = in.Images
	}
	item := state.CrewItem{ThreadID: thread, AuthorKind: "owner", Kind: "message", Body: jsonBody(body), OpID: in.OpID, To: in.To, ReplyTo: in.ReplyTo}
	saved, turn, err := s.store.RouteCrewMessage(ctx, account, item, routeAgent)
	return routed(saved, turn), err
}

func validOwnerOp(op string) bool {
	// Internal item keys contain a colon. Owner keys remain opaque except for that namespace.
	return strings.TrimSpace(op) == op && op != "" && len(op) <= 256 && !strings.Contains(op, ":")
}

type transfer struct {
	To        string `json:"to"`
	From      string `json:"from"`
	Objective string `json:"objective"`
	DoneWhen  string `json:"done_when,omitempty"`
	Question  string `json:"question,omitempty"`
	Mode      string `json:"mode"`
	TurnID    string `json:"turn_id"`
	Text      string `json:"text,omitempty"`
}

func (s *Service) routeTool(ctx context.Context, b runtimecrew.Binding, name string, raw json.RawMessage) (json.RawMessage, error) {
	turn, err := s.store.CrewTurn(ctx, b.AccountID, b.TurnID)
	if err != nil {
		return nil, err
	}
	if name == "ask_owner" {
		var req struct {
			Question string   `json:"question"`
			Options  []string `json:"options"`
		}
		if json.Unmarshal(raw, &req) != nil || strings.TrimSpace(req.Question) == "" || len(req.Question) > 4096 || len(req.Options) > 8 {
			return nil, state.ErrCrewInvalid
		}
		for _, opt := range req.Options {
			if strings.TrimSpace(opt) == "" || len(opt) > 512 {
				return nil, state.ErrCrewInvalid
			}
		}
		item := state.CrewItem{Kind: "question", OpID: "question:" + b.TurnID, ReplyTo: turn.TriggerSeq, Body: jsonBody(map[string]any{"question": req.Question, "options": req.Options, "turn_id": b.TurnID})}
		_, err = s.store.FinishCrewTurnAndAppend(ctx, b.AccountID, b.TurnID, b.Attempt, state.CrewTurnExecution{Status: "needs_you"}, time.Now(), item)
		if err == nil {
			s.cancelThread(b.ThreadID)
		}
		return jsonBody(map[string]bool{"asked": true}), err
	}
	var req transfer
	if json.Unmarshal(raw, &req) != nil {
		return nil, state.ErrCrewInvalid
	}
	req.Mode, req.TurnID, req.Text, req.From = name, b.TurnID, "", b.AgentID
	if strings.TrimSpace(req.To) == "" || len(req.To) > 256 {
		return nil, state.ErrCrewInvalid
	}
	if name == "ask_agent" {
		req.Objective, req.DoneWhen = req.Question, ""
	} else {
		req.Question = ""
	}
	if strings.TrimSpace(req.Objective) == "" || len(req.Objective) > 4096 || len(req.DoneWhen) > 4096 {
		return nil, state.ErrCrewInvalid
	}
	item := state.CrewItem{ThreadID: b.ThreadID, AuthorKind: "agent", AuthorID: b.AgentID, Kind: "handoff", OpID: "handoff:" + b.TurnID, ReplyTo: turn.TriggerSeq, To: []string{req.To}, Body: jsonBody(req)}
	if _, err := s.store.CrewItemByOp(ctx, b.AccountID, b.ThreadID, item.OpID); err == nil {
		saved, next, err := s.store.AppendItemAndEnqueue(ctx, b.AccountID, item, state.CrewTurn{})
		return jsonBody(routed(saved, next)), err
	} else if !errors.Is(err, state.ErrCrewNotFound) {
		return nil, err
	}
	chain, err := s.store.CrewTurns(ctx, b.AccountID, b.ThreadID, "")
	if err != nil {
		return nil, err
	}
	if slices.ContainsFunc(chain, func(t state.CrewTurn) bool { return t.ChainRoot == turn.ChainRoot && t.AgentID == req.To }) {
		return nil, state.ErrCrewConflict
	}
	if turn.ChainDepth >= chainLimit {
		req.Text = "Stopped after 4 turns"
		item.Kind, item.AuthorKind, item.AuthorID, item.OpID, item.Body = "notice", "system", "", "cap:"+b.TurnID, jsonBody(req)
		_, err := s.store.AppendItem(ctx, b.AccountID, item)
		return jsonBody(map[string]bool{"stopped": true}), err
	}
	next := state.CrewTurn{AgentID: req.To, ChainRoot: turn.ChainRoot, ChainDepth: turn.ChainDepth + 1}
	saved, next, err := s.store.AppendItemAndEnqueue(ctx, b.AccountID, item, next)
	s.signal()
	return jsonBody(routed(saved, next)), err
}

func (s *Service) continueThread(ctx context.Context, account, thread string) (postResult, error) {
	// The latest unconsumed cap notice is itself the stable continuation intent.
	notice, err := s.store.CrewChainNotice(ctx, account, thread)
	if err != nil {
		return postResult{}, err
	}
	if !strings.HasPrefix(notice.OpID, "cap:") {
		return postResult{}, state.ErrCrewConflict
	}
	var req transfer
	if err := json.Unmarshal(notice.Body, &req); err != nil {
		return postResult{}, err
	}
	previous, err := s.store.CrewTurn(ctx, account, req.TurnID)
	if err != nil {
		return postResult{}, err
	}
	if previous.Status == "canceled" || previous.Status == "interrupted" {
		return postResult{}, state.ErrCrewConflict
	}
	item := state.CrewItem{ThreadID: thread, AuthorKind: "system", Kind: "handoff", Body: jsonBody(req), OpID: "continue:" + notice.ID, ReplyTo: notice.Seq, To: notice.To}
	saved, turn, err := s.store.AppendItemAndEnqueue(ctx, account, item, state.CrewTurn{AgentID: req.To})
	return routed(saved, turn), err
}
