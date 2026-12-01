package gateway

import (
	"context"
	"crypto/sha256"
	"encoding/json"
	"errors"
	"io"
	"net/http"
	"regexp"
	"sort"
	"strconv"
	"strings"
	"time"

	"github.com/olegpustovit/agentpack/internal/network"
	"github.com/olegpustovit/agentpack/internal/obs"
	"github.com/olegpustovit/agentpack/internal/state"
)

func (g *Gateway) registerTelemetry(mux routeRegistrar) {
	mux.HandleFunc("POST /api/telemetry", g.telemetry)
	mux.HandleFunc("GET /api/ui-usage", g.readUIUsage)
	mux.HandleFunc("GET /api/debug/timings", g.readChatTimings)
	mux.HandleFunc("POST /api/debug/timings", g.writeChatTiming)
}

type telemetryWindow struct {
	since time.Time
	count int
}

type browserError struct {
	Name        string           `json:"name"`
	UIBuildID   string           `json:"ui_build_id"`
	Message     string           `json:"message"`
	Stack       string           `json:"stack"`
	Traceparent string           `json:"traceparent"`
	Route       string           `json:"route"`
	Search      map[string]any   `json:"search"`
	Viewport    []int            `json:"viewport"`
	Breadcrumbs []map[string]any `json:"breadcrumbs"`
}

type browserUse struct {
	ID     string `json:"id"`
	Route  string `json:"route"`
	Device string `json:"device"`
	N      int    `json:"n"`
}

var (
	uiUsageID     = regexp.MustCompile(`^[a-z0-9][a-z0-9.-]{0,63}$`)
	uiUsageRoute  = regexp.MustCompile(`^/[A-Za-z0-9._$/-]{0,127}$`)
	uiUsageDevice = regexp.MustCompile(`^(desktop|phone)$`)
)

func (a *gatewayAuth) allowTelemetry(r *http.Request, count int, now time.Time) int {
	cookie, err := r.Cookie(cookieName(r))
	if err != nil {
		return http.StatusUnauthorized
	}
	key := sha256.Sum256([]byte(cookie.Value))
	if !a.authenticated(r) {
		return http.StatusUnauthorized
	}
	a.mu.Lock()
	defer a.mu.Unlock()
	if a.telemetry == nil {
		a.telemetry = make(map[[32]byte]telemetryWindow)
	}
	for key, window := range a.telemetry {
		if now.Sub(window.since) >= time.Minute {
			delete(a.telemetry, key)
		}
	}
	window := a.telemetry[key]
	if now.Sub(window.since) >= time.Minute {
		window = telemetryWindow{since: now}
	}
	if window.count+count > 60 {
		return http.StatusTooManyRequests
	}
	window.count += count
	a.telemetry[key] = window
	return http.StatusNoContent
}

func (g *Gateway) telemetry(w http.ResponseWriter, r *http.Request) {
	// Local bearer and peer transports do not authorize browser telemetry.
	email := g.auth.email(r)
	if email == "" {
		http.Error(w, "login required", http.StatusUnauthorized)
		return
	}
	var batch struct {
		Events []browserError `json:"events"`
		Uses   []browserUse   `json:"uses"`
	}
	data, err := io.ReadAll(http.MaxBytesReader(w, r.Body, 64<<10))
	if err == nil {
		err = json.Unmarshal(data, &batch)
	}
	if err != nil {
		var oversized *http.MaxBytesError
		status := http.StatusBadRequest
		if errors.As(err, &oversized) {
			status = http.StatusRequestEntityTooLarge
		}
		http.Error(w, "invalid telemetry batch", status)
		return
	}
	if len(batch.Events) > 60 || len(batch.Uses) > 200 || (len(batch.Events) == 0 && len(batch.Uses) == 0) {
		http.Error(w, "invalid telemetry event count", http.StatusBadRequest)
		return
	}
	if len(batch.Uses) > 0 {
		if err := validateBrowserUses(batch.Uses); err != nil {
			http.Error(w, err.Error(), http.StatusBadRequest)
			return
		}
	}
	cost := len(batch.Events)
	if cost == 0 {
		cost = 1
	}
	if status := g.auth.allowTelemetry(r, cost, time.Now()); status != http.StatusNoContent {
		http.Error(w, "telemetry limit reached", status)
		return
	}
	if len(batch.Events) > 0 {
		if g.logs == nil {
			http.Error(w, "diagnostics unavailable", http.StatusServiceUnavailable)
			return
		}
		nodeID, err := g.store.NodeID(r.Context())
		if err != nil {
			http.Error(w, "gateway state unavailable", http.StatusServiceUnavailable)
			return
		}
		metadata := obs.BuildMetadata(g.options.Version, nodeID, "ui")
		for _, input := range batch.Events {
			// The upload's HTTP span is separate from the original browser failure.
			ctx := obs.WithSink(obs.WithTrace(context.Background(), input.Traceparent), g.logs, metadata)
			_, event := obs.Start(ctx, "ui.error", input.Name)
			event.User = email
			event.Set("error_name", input.Name)
			event.Set("ui_build_id", input.UIBuildID)
			event.Set("message", input.Message)
			event.Set("route", input.Route)
			event.Set("search", input.Search)
			event.Set("browser", r.UserAgent())
			if len(input.Viewport) == 2 {
				event.Set("viewport", map[string]any{"width": input.Viewport[0], "height": input.Viewport[1]})
			}
			if len(input.Breadcrumbs) > 30 {
				input.Breadcrumbs = input.Breadcrumbs[len(input.Breadcrumbs)-30:]
			}
			breadcrumbs := make([]any, 0, len(input.Breadcrumbs))
			for _, crumb := range input.Breadcrumbs {
				clean := make(map[string]any)
				for _, key := range []string{"kind", "name", "trace_id", "status"} {
					clean[key] = crumb[key]
				}
				breadcrumbs = append(breadcrumbs, clean)
			}
			event.Set("breadcrumbs", breadcrumbs)
			event.Fail(errors.New(input.Message))
			event.Stack = strings.Clone(input.Stack)
			event.End()
		}
	}
	if len(batch.Uses) > 0 {
		day := time.Now().UTC().Format(time.DateOnly)
		rows := make([]state.UIUsageRow, len(batch.Uses))
		for i, use := range batch.Uses {
			rows[i] = state.UIUsageRow{Day: day, ID: use.ID, Route: use.Route, Device: use.Device, N: use.N}
		}
		if err := g.store.RecordUIUsage(r.Context(), day, rows); err != nil {
			_, event := obs.Start(obs.WithSink(r.Context(), g.logs, obs.BuildMetadata(g.options.Version, "", "gateway")), "gateway.ui_usage", "record")
			event.Fail(err)
			event.End()
			http.Error(w, "could not store interface use", http.StatusServiceUnavailable)
			return
		}
	}
	w.WriteHeader(http.StatusNoContent)
}

func validateBrowserUses(uses []browserUse) error {
	for _, use := range uses {
		if !uiUsageID.MatchString(use.ID) {
			return errors.New("invalid use id")
		}
		if use.Route == "" || !uiUsageRoute.MatchString(use.Route) {
			return errors.New("invalid use route")
		}
		if !uiUsageDevice.MatchString(use.Device) {
			return errors.New("invalid use device")
		}
		if use.N < 1 || use.N > 10_000 {
			return errors.New("invalid use count")
		}
	}
	return nil
}

type uiUsageResponse struct {
	Days   int              `json:"days"`
	Rows   []uiUsageSummary `json:"rows"`
	Viewed []string         `json:"viewed"`
}

type uiUsageSummary struct {
	ID   string `json:"id"`
	Uses int    `json:"uses"`
	Days int    `json:"days"`
}

func (g *Gateway) readUIUsage(w http.ResponseWriter, r *http.Request) {
	if g.auth.email(r) == "" {
		http.Error(w, "login required", http.StatusUnauthorized)
		return
	}
	days := 30
	if raw := r.URL.Query().Get("days"); raw != "" {
		n, err := strconv.Atoi(raw)
		if err != nil || n < 1 || n > 180 {
			http.Error(w, "days must be between 1 and 180", http.StatusBadRequest)
			return
		}
		days = n
	}
	since := state.UIUsageCutoff(time.Now(), days)
	rows, err := g.store.ListUIUsage(r.Context(), since)
	if err != nil {
		_, event := obs.Start(obs.WithSink(r.Context(), g.logs, obs.BuildMetadata(g.options.Version, "", "gateway")), "gateway.ui_usage", "list")
		event.Fail(err)
		event.End()
		http.Error(w, "could not read interface use", http.StatusServiceUnavailable)
		return
	}
	type agg struct {
		uses int
		days map[string]bool
	}
	byID := map[string]*agg{}
	viewed := map[string]bool{}
	for _, row := range rows {
		if strings.HasPrefix(row.ID, "view.") {
			viewed[row.ID] = true
			continue
		}
		if strings.HasPrefix(row.ID, "untagged.") {
			continue
		}
		item := byID[row.ID]
		if item == nil {
			item = &agg{days: map[string]bool{}}
			byID[row.ID] = item
		}
		item.uses += row.N
		item.days[row.Day] = true
	}
	out := make([]uiUsageSummary, 0, len(byID))
	for id, item := range byID {
		out = append(out, uiUsageSummary{ID: id, Uses: item.uses, Days: len(item.days)})
	}
	sort.Slice(out, func(i, j int) bool {
		if out[i].Uses != out[j].Uses {
			return out[i].Uses > out[j].Uses
		}
		return out[i].ID < out[j].ID
	})
	viewList := make([]string, 0, len(viewed))
	for id := range viewed {
		viewList = append(viewList, id)
	}
	sort.Strings(viewList)
	network.WriteJSON(w, uiUsageResponse{Days: days, Rows: out, Viewed: viewList})
}

func (g *Gateway) runUIUsagePrune(ctx context.Context, interval time.Duration) {
	ticker := time.NewTicker(interval)
	defer ticker.Stop()
	for {
		if _, err := g.store.PruneUIUsage(ctx, time.Now(), 180); err != nil && ctx.Err() == nil {
			_, event := obs.Start(obs.WithSink(ctx, g.logs, obs.BuildMetadata(g.options.Version, "", "gateway")), "gateway.ui_usage", "prune")
			event.Fail(err)
			event.End()
		}
		select {
		case <-ctx.Done():
			return
		case <-ticker.C:
		}
	}
}

func (g *Gateway) localBrowserTiming(r *http.Request) bool {
	return g.origin != nil && strings.EqualFold(r.Host, g.origin.Host) && loopbackPeer(r) &&
		r.Header.Get("Forwarded") == "" && r.Header.Get("X-Forwarded-For") == "" &&
		r.Header.Get("X-Forwarded-Host") == "" && r.Header.Get("X-Forwarded-Proto") == ""
}

func (g *Gateway) writeChatTiming(w http.ResponseWriter, r *http.Request) {
	if !g.localBrowserTiming(r) || g.auth.email(r) == "" {
		http.Error(w, "local browser session required", http.StatusForbidden)
		return
	}
	var input struct {
		Name       string  `json:"name"`
		DurationMS float64 `json:"duration_ms"`
	}
	r.Body = http.MaxBytesReader(w, r.Body, 256)
	if !network.ReadJSON(w, r, &input) {
		return
	}
	if input.Name != "chat-first-frame" && input.Name != "prompt-confirmed" || input.DurationMS < 0 || input.DurationMS > 120_000 {
		http.Error(w, "invalid chat timing", http.StatusBadRequest)
		return
	}
	g.chatTimings.Store(input.Name, input.DurationMS)
	w.WriteHeader(http.StatusNoContent)
}

func (g *Gateway) readChatTimings(w http.ResponseWriter, r *http.Request) {
	if !g.localBrowserTiming(r) || !g.localRequest(r) {
		http.Error(w, "local access only", http.StatusForbidden)
		return
	}
	samples := make(map[string]float64, 2)
	g.chatTimings.Range(func(name, duration any) bool {
		samples[name.(string)] = duration.(float64)
		return true
	})
	network.WriteJSON(w, samples)
}
