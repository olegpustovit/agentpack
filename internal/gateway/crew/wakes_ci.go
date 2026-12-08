package crew

import (
	"cmp"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"
	"net/url"
	"strconv"
	"strings"
	"time"

	"github.com/olegpustovit/agentpack/internal/obs"
	"github.com/olegpustovit/agentpack/internal/state"
)

func (s *WakeScheduler) pollCI(ctx context.Context, account string, epoch int64, wake state.CrewWake, now time.Time) error {
	authority, err := s.Store.ActiveCrewAuthority(ctx)
	if err != nil {
		return err
	}
	if authority.Epoch != epoch {
		return state.ErrCrewUnavailable
	}
	next := now.Add(wakePoll).UnixMilli()
	current, err := s.checkGitHub(ctx, account, wake.Spec)
	if ctx.Err() != nil {
		return ctx.Err()
	}
	now = s.now()
	if err == nil && (wake.CIState == "" || current == wake.CIState) {
		return s.Store.ObserveCrewWake(ctx, account, wake, epoch, now, next, current)
	}
	slot := state.CrewWakeSlot{DueAt: wake.NextDue, NextDue: next, Status: "queued", CIState: current}
	if err != nil {
		_, event := obs.Start(ctx, "crew.wake", "poll GitHub")
		event.Set("wake_id", wake.ID)
		event.Fail(err)
		event.End()
		slot.Status = "failed"
	}
	_, err = s.claim(ctx, account, epoch, wake, slot, now, "")
	if errors.Is(err, state.ErrCrewBusy) {
		// Keep the last dispatched state so a persistent change can wake at the next eligible poll.
		return s.Store.ObserveCrewWake(ctx, account, wake, epoch, now, next, wake.CIState)
	}
	return err
}

func (s *WakeScheduler) checkGitHub(ctx context.Context, account string, spec state.CrewWakeSchedule) (string, error) {
	if s.GitHubToken == nil || !validCISchedule(spec) {
		return "", state.ErrCrewInvalid
	}
	ctx, cancel := context.WithTimeout(ctx, 15*time.Second)
	defer cancel()
	token, err := s.GitHubToken(ctx, account, spec)
	if err != nil || token == "" || strings.ContainsAny(token, "\r\n\x00") {
		return "", errors.New("project Git identity token unavailable")
	}
	client := *cmp.Or(s.HTTPClient, http.DefaultClient)
	client.CheckRedirect = func(*http.Request, []*http.Request) error { return http.ErrUseLastResponse }
	base := strings.TrimRight(cmp.Or(s.GitHubURL, "https://api.github.com"), "/")
	target := base + "/repos/" + spec.Repo + "/commits/" + url.PathEscape("refs/heads/"+spec.Branch) + "/check-runs?per_page=100&page="
	health := "none"
	// shortcut: stop after 1,000 checks, increase the bound if real projects exceed it.
	for page := 1; page <= 10; page++ {
		req, err := http.NewRequestWithContext(ctx, http.MethodGet, target+strconv.Itoa(page), nil)
		if err != nil {
			return "", errors.New("invalid GitHub checks endpoint")
		}
		req.Header.Set("Authorization", "Bearer "+token)
		req.Header.Set("Accept", "application/vnd.github+json")
		req.Header.Set("X-GitHub-Api-Version", "2022-11-28")
		resp, err := client.Do(req)
		if err != nil {
			return "", errors.New("GitHub checks request failed")
		}
		if resp.StatusCode != http.StatusOK {
			resp.Body.Close()
			return "", fmt.Errorf("GitHub checks returned HTTP %d", resp.StatusCode)
		}
		var checks struct {
			Runs []struct {
				Status     string `json:"status"`
				Conclusion string `json:"conclusion"`
			} `json:"check_runs"`
		}
		body, err := io.ReadAll(io.LimitReader(resp.Body, (4<<20)+1))
		resp.Body.Close()
		if err != nil || len(body) > 4<<20 || json.Unmarshal(body, &checks) != nil || checks.Runs == nil {
			return "", errors.New("invalid GitHub checks response")
		}
		for _, check := range checks.Runs {
			if check.Status != "completed" {
				health = "pending"
				continue
			}
			switch check.Conclusion {
			case "success", "neutral", "skipped":
				if health == "none" {
					health = "passed"
				}
			default:
				return "failed", nil
			}
		}
		if !strings.Contains(resp.Header.Get("Link"), "rel=\"next\"") {
			return health, nil
		}
	}
	return "", errors.New("GitHub checks exceeded the page limit")
}
