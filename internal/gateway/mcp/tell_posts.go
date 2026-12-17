package mcp

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"net/http"
	"net/url"

	"github.com/olegpustovit/agentpack/internal/obs"
	"github.com/olegpustovit/agentpack/internal/session"
)

type tellPost struct {
	op, chat, thread, agent, actor, text string
	seq                                  int64
	failure                              int
}

func (m *Server) tellPost(ctx context.Context, op string) (tellPost, error) {
	p := tellPost{op: op}
	err := m.store.Reader.QueryRowContext(ctx, `SELECT chat_id,thread_id,agent_id,actor,text,seq,failure
		FROM crew_tell_posts WHERE op_id=?`, op).Scan(&p.chat, &p.thread, &p.agent, &p.actor, &p.text, &p.seq, &p.failure)
	return p, err
}

// A retry must reuse the original thread and body even if the chat title or newest thread changed.
func (m *Server) reserveTellPost(ctx context.Context, actor session.Actor, op, thread, agent, text string) (tellPost, error) {
	raw, err := json.Marshal(actor)
	if err != nil {
		return tellPost{}, err
	}
	if _, err := m.store.DB.ExecContext(ctx, `INSERT INTO crew_tell_posts(op_id,chat_id,thread_id,agent_id,actor,text)
		VALUES(?,?,?,?,?,?) ON CONFLICT(op_id) DO NOTHING`, op, actor.Chat, thread, agent, string(raw), text); err != nil {
		return tellPost{}, err
	}
	return m.tellPost(ctx, op)
}

func (m *Server) sendTellPost(ctx context.Context, event *obs.Event, name string, p tellPost) (toldAgent, error) {
	out := toldAgent{Agent: name, Thread: p.thread, Link: "/agents/t/" + p.thread, Status: "posted"}
	seq, err := m.deliverTellPost(ctx, p)
	if err == nil {
		out.Seq = seq
		return out, nil
	}
	if tellPostUnavailable(err) {
		out.Status = "queued"
		out.Message = "The thread's gateway is unavailable. The message will be delivered when it reconnects."
		return out, nil
	}
	event.Fail(err)
	return toldAgent{}, err
}

func tellPostUnavailable(err error) bool {
	switch apiStatus(err) {
	case http.StatusBadGateway, http.StatusServiceUnavailable, http.StatusGatewayTimeout:
		return true
	default:
		return false
	}
}

func tellPostRejection(status int) error {
	switch status {
	case http.StatusUnauthorized, http.StatusForbidden:
		return errors.New("the gateway refused this account; check the owner's sign-in and mesh access")
	case http.StatusNotFound, http.StatusConflict:
		return errors.New("the Crew agent or thread is unavailable for new posts; check the thread and ask the person to mention the agent again")
	case http.StatusBadRequest, http.StatusUnprocessableEntity, http.StatusRequestEntityTooLarge:
		return errors.New("the Crew thread refused the post; shorten the message or check its contents and try again")
	default:
		return nil
	}
}

func (m *Server) deliverTellPost(ctx context.Context, p tellPost) (int64, error) {
	if p.seq != 0 || p.failure != 0 {
		return p.seq, tellPostRejection(p.failure)
	}
	var actor session.Actor
	if err := json.Unmarshal([]byte(p.actor), &actor); err != nil {
		return 0, errors.New("invalid saved Crew post actor")
	}
	actor.Chat = p.chat
	attempt, cancel := context.WithTimeout(session.WithActor(ctx, actor), agentTaskDeliveryTimeout)
	defer cancel()
	posted, err := callAPI[struct {
		Item struct {
			Seq int64 `json:"seq"`
		} `json:"item"`
	}](attempt, m, "", http.MethodPost, "/api/crew/threads/"+url.PathEscape(p.thread)+"/items", map[string]any{
		"op_id": p.op, "text": p.text, "to": []string{p.agent},
	})
	if err != nil && errors.Is(attempt.Err(), context.DeadlineExceeded) && ctx.Err() == nil {
		err = &apiError{status: http.StatusGatewayTimeout}
	}
	if tellPostUnavailable(err) {
		return 0, &apiError{status: apiStatus(err), message: "Crew thread gateway unavailable"}
	}
	status := apiStatus(err)
	rejected := tellPostRejection(status)
	if rejected == nil && (err != nil || posted.Item.Seq <= 0) {
		return 0, errors.New("could not confirm the Crew post; retry the same tell_agent call")
	}
	// Keep the receipt and clear the message after a definitive result. The thread route dedupes a lost reply.
	if _, err := m.store.DB.ExecContext(ctx, `UPDATE crew_tell_posts SET seq=?,failure=?,actor='',text=''
		WHERE op_id=? AND seq=0 AND (failure=0 OR ? > 0)`, posted.Item.Seq, status, p.op, posted.Item.Seq); err != nil {
		return 0, fmt.Errorf("save Crew post receipt: %w", err)
	}
	return posted.Item.Seq, rejected
}

// WakeTellPosts retries pending Crew posts when a Crew agent wakes.
func (m *Server) WakeTellPosts() {
	select {
	case m.tellPostsWake <- struct{}{}:
	default:
	}
}

func (m *Server) retryTellPosts(ctx context.Context) error {
	rows, err := m.store.Reader.QueryContext(ctx, "SELECT op_id FROM crew_tell_posts WHERE seq=0 AND failure=0")
	if err != nil {
		return err
	}
	var ops []string
	for rows.Next() {
		var op string
		if err := rows.Scan(&op); err != nil {
			_ = rows.Close()
			return err
		}
		ops = append(ops, op)
	}
	if err := rows.Err(); err != nil {
		return err
	}
	for _, op := range ops {
		p, err := m.tellPost(ctx, op)
		if err != nil {
			return err
		}
		attempt, event := obs.Start(ctx, "crew", "retry_post")
		event.Set("session_id", p.chat)
		event.Set("thread_id", p.thread)
		_, err = m.deliverTellPost(attempt, p)
		if err != nil && ctx.Err() == nil {
			event.Fail(err)
		}
		event.End()
	}
	return nil
}
