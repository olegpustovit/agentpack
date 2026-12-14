package codex

import (
	"context"
	"encoding/json"
	"fmt"
	"os"
	"os/exec"
	"sort"
	"time"

	base "github.com/olegpustovit/agentpack/internal/harness"
)

const (
	limitsSource        = "codex app-server account/rateLimits/read"
	limitsClientVersion = "agentpack"
)

type rateLimitWindow struct {
	UsedPercent        float64 `json:"usedPercent"`
	WindowDurationMins *int64  `json:"windowDurationMins"`
	ResetsAt           *int64  `json:"resetsAt"`
}

type rateLimitSnapshot struct {
	LimitID   *string          `json:"limitId"`
	LimitName *string          `json:"limitName"`
	PlanType  *string          `json:"planType"`
	Primary   *rateLimitWindow `json:"primary"`
	Secondary *rateLimitWindow `json:"secondary"`
}

type rateLimitsResponse struct {
	RateLimits          *rateLimitSnapshot           `json:"rateLimits"`
	RateLimitsByLimitID map[string]rateLimitSnapshot `json:"rateLimitsByLimitId"`
}

// ReadLimits asks the authenticated Codex app-server for account rate limits. It uses the
// user's existing login, including Agentpack's shared auth store, and sends no inference turns.
func ReadLimits(ctx context.Context, codexHome string) base.LimitSnapshot {
	return readLimitsWithPlan(ctx, codexHome, nativePlan)
}

func readLimitsWithPlan(ctx context.Context, codexHome string, plan planCall) base.LimitSnapshot {
	snapshot, exe := base.ProbeLimits(base.Codex, limitsSource)
	if exe == "" {
		return snapshot
	}
	if codexHome == "" && os.Getenv("CODEX_HOME") == "" {
		var err error
		codexHome, err = os.MkdirTemp("", "agentpack-codex-limits-")
		if err != nil {
			snapshot.Error = "create limits home: " + err.Error()
			return snapshot
		}
		defer os.RemoveAll(codexHome)
		native, ok := nativeHome()
		if !ok {
			snapshot.Error = "cannot locate Codex credentials"
			return snapshot
		}
		if err := prepareAuth(native, codexHome); err != nil {
			snapshot.Error = "prepare limits credentials: " + err.Error()
			return snapshot
		}
		if err := forceAuthFileStore(codexHome); err != nil {
			snapshot.Error = "configure limits credentials: " + err.Error()
			return snapshot
		}
	}
	ctx, cancel := context.WithTimeout(ctx, 15*time.Second)
	defer cancel()
	request := limitsRequest(plan)
	cmd := exec.CommandContext(ctx, exe, request[0])
	cmd.Env = withCodexHome(os.Environ(), codexHome)
	rpc, err := base.StartStdioRPC(ctx, cmd, "codex app-server", "codex app-server")
	if err != nil {
		snapshot.Error = err.Error()
		return snapshot
	}
	defer rpc.Close()

	if err := rpc.Send(request[2:]...); err != nil {
		snapshot.Error = err.Error()
		return snapshot
	}

	result, err := rpc.Await(request[1])
	if err != nil {
		snapshot.Error = err.Error()
		return snapshot
	}
	snapshot.Windows, snapshot.Plan, err = parseLimitWindows(result, plan)
	if err != nil {
		snapshot.Error = "unexpected rate-limit response: " + err.Error()
		return snapshot
	}
	if len(snapshot.Windows) == 0 {
		snapshot.Error = "codex reported no rate-limit windows"
		return snapshot
	}
	snapshot.State = base.LimitStateAvailable
	return snapshot
}

func limitsRequest(plan planCall) []string {
	if request := plan(opLimits); len(request) == 5 {
		return request
	}
	return []string{
		"app-server", "2",
		`{"id":1,"method":"initialize","params":{"clientInfo":{"name":"agentpack","version":"` + limitsClientVersion + `"}}}`,
		`{"method":"initialized"}`,
		`{"id":2,"method":"account/rateLimits/read","params":null}`,
	}
}

func parseLimitWindows(response []byte, plan planCall) ([]base.LimitWindow, string, error) {
	if result := plan(opLimits, string(response)); len(result) == 2 && result[0] == "plan" {
		var usage struct {
			Plan    string
			Windows []struct {
				base.LimitWindow
				ResetUnixSeconds *int64 `json:"reset_unix_seconds"`
			}
		}
		if json.Unmarshal([]byte(result[1]), &usage) == nil {
			var windows []base.LimitWindow
			for _, item := range usage.Windows {
				window := item.LimitWindow
				if item.ResetUnixSeconds != nil {
					resetAt := time.Unix(*item.ResetUnixSeconds, 0).UTC()
					window.ResetAt = &resetAt
				}
				windows = append(windows, window)
			}
			return windows, usage.Plan, nil
		}
	}
	var usage rateLimitsResponse
	if err := json.Unmarshal(response, &usage); err != nil {
		return nil, "", err
	}
	windows, name := limitWindows(usage)
	return windows, name, nil
}

func limitWindows(usage rateLimitsResponse) ([]base.LimitWindow, string) {
	buckets := usage.RateLimitsByLimitID
	if len(buckets) == 0 && usage.RateLimits != nil {
		buckets = map[string]rateLimitSnapshot{"codex": *usage.RateLimits}
	}
	keys := make([]string, 0, len(buckets))
	for key := range buckets {
		keys = append(keys, key)
	}
	sort.Strings(keys)
	var windows []base.LimitWindow
	plan := ""
	for _, key := range keys {
		bucket := buckets[key]
		if plan == "" && bucket.PlanType != nil {
			plan = *bucket.PlanType
		}
		name := key
		if bucket.LimitName != nil && *bucket.LimitName != "" {
			name = *bucket.LimitName
		}
		for _, slot := range []struct {
			id     string
			window *rateLimitWindow
		}{{"primary", bucket.Primary}, {"secondary", bucket.Secondary}} {
			if slot.window == nil {
				continue
			}
			windows = append(windows, windowFrom(key, slot.id, name, slot.window))
		}
	}
	return windows, plan
}

func windowFrom(bucket, slot, name string, window *rateLimitWindow) base.LimitWindow {
	used := clampPercent(window.UsedPercent)
	remaining := 100 - used
	result := base.LimitWindow{
		ID:               bucket + "/" + slot,
		Label:            name + " " + slot,
		UsedPercent:      &used,
		RemainingPercent: &remaining,
	}
	if window.WindowDurationMins != nil {
		seconds := *window.WindowDurationMins * 60
		result.DurationSeconds = &seconds
		result.Label = name + " " + durationLabel(seconds)
	}
	if window.ResetsAt != nil {
		resetAt := time.Unix(*window.ResetsAt, 0).UTC()
		result.ResetAt = &resetAt
	}
	return result
}

func clampPercent(value float64) float64 {
	return min(max(value, 0), 100)
}

func durationLabel(seconds int64) string {
	switch {
	case seconds%86400 == 0:
		return fmt.Sprintf("%dd", seconds/86400)
	case seconds%3600 == 0:
		return fmt.Sprintf("%dh", seconds/3600)
	default:
		return fmt.Sprintf("%dm", seconds/60)
	}
}
