package gateway

import (
	"context"
	"encoding/json"
	"fmt"
	"net/http"
	"net/url"
	"sort"
	"strconv"
)

// ReadUIUsage loads interface-use counts from the local gateway, and optionally from each peer via ?node=.
func ReadUIUsage(ctx context.Context, home string, days int, allNodes bool) (uiUsageResponse, error) {
	if days < 1 || days > 180 {
		return uiUsageResponse{}, fmt.Errorf("days must be between 1 and 180")
	}
	local, err := fetchUIUsage(ctx, home, days, "")
	if err != nil {
		return uiUsageResponse{}, err
	}
	if !allNodes {
		return local, nil
	}
	nodes, err := listUIUsageNodes(ctx, home)
	if err != nil {
		return local, nil
	}
	merged := map[string]*uiUsageSummary{}
	for _, row := range local.Rows {
		copy := row
		merged[row.ID] = &copy
	}
	viewed := map[string]bool{}
	for _, id := range local.Viewed {
		viewed[id] = true
	}
	for _, node := range nodes {
		peer, err := fetchUIUsage(ctx, home, days, node)
		if err != nil {
			continue
		}
		for _, row := range peer.Rows {
			item := merged[row.ID]
			if item == nil {
				copy := row
				merged[row.ID] = &copy
				continue
			}
			item.Uses += row.Uses
			if row.Days > item.Days {
				item.Days = row.Days
			}
		}
		for _, id := range peer.Viewed {
			viewed[id] = true
		}
	}
	out := make([]uiUsageSummary, 0, len(merged))
	for _, row := range merged {
		out = append(out, *row)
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
	return uiUsageResponse{Days: days, Rows: out, Viewed: viewList}, nil
}

func fetchUIUsage(ctx context.Context, home string, days int, node string) (uiUsageResponse, error) {
	query := url.Values{"days": {strconv.Itoa(days)}}
	if node != "" {
		query.Set("node", node)
	}
	data, err := NodeRequest(ctx, home, http.MethodGet, "/api/ui-usage?"+query.Encode())
	if err != nil {
		return uiUsageResponse{}, err
	}
	var report uiUsageResponse
	if err := json.Unmarshal(data, &report); err != nil {
		return uiUsageResponse{}, fmt.Errorf("invalid ui-usage response")
	}
	return report, nil
}

func listUIUsageNodes(ctx context.Context, home string) ([]string, error) {
	data, err := NodeRequest(ctx, home, http.MethodGet, "/api/nodes")
	if err != nil {
		return nil, err
	}
	var nodes []struct {
		ID     string `json:"id"`
		Online bool   `json:"online"`
	}
	if err := json.Unmarshal(data, &nodes); err != nil {
		return nil, fmt.Errorf("invalid nodes response")
	}
	out := make([]string, 0, len(nodes))
	for _, node := range nodes {
		if node.Online && node.ID != "" {
			out = append(out, node.ID)
		}
	}
	return out, nil
}
