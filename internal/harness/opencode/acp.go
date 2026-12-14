package opencode

import (
	"encoding/json"

	base "github.com/olegpustovit/agentpack/internal/harness"
)

const childSessionUpdatesMeta = "opencode/child-session-updates"

func acpLaunch(ctx base.LaunchContext) (base.ACPLaunch, error) {
	plan := nativePlan(3)
	if len(plan) != 2 {
		plan = []string{"acp", childSessionUpdatesMeta}
	}
	ctx.Arguments = plan[:1]
	command, finish, err := launch(ctx)
	if err != nil {
		return base.ACPLaunch{}, err
	}
	return base.ACPLaunch{Cmd: command, Finish: finish, AdaptAgent: func(line []byte) base.AgentAdaptResult { return adaptAgentLineWithMeta(line, plan[1]) }}, nil
}

func adaptAgentLine(line []byte) base.AgentAdaptResult {
	return adaptAgentLineWithMeta(line, childSessionUpdatesMeta)
}

func adaptAgentLineWithMeta(line []byte, metaKey string) base.AgentAdaptResult {
	var envelope struct {
		Method string         `json:"method"`
		Params map[string]any `json:"params"`
	}
	if err := json.Unmarshal(line, &envelope); err != nil || envelope.Method != "session/update" {
		return base.AgentAdaptResult{}
	}
	meta, _ := envelope.Params["_meta"].(map[string]any)
	if meta == nil {
		return base.AgentAdaptResult{}
	}
	raw, ok := meta[metaKey]
	if !ok {
		return base.AgentAdaptResult{}
	}
	items, ok := raw.([]any)
	if !ok {
		return base.AgentAdaptResult{Forward: []byte{}}
	}
	var log []base.LogKind
	for _, item := range items {
		row, ok := item.(map[string]any)
		if !ok {
			continue
		}
		groupID := groupedToolID(row)
		if groupID == "" {
			continue
		}
		payload := map[string]any{}
		for k, v := range row {
			payload[k] = v
		}
		payload["toolCallId"] = groupID
		encoded, err := json.Marshal(payload)
		if err != nil {
			continue
		}
		log = append(log, base.LogKind{Kind: "tool_call", Payload: encoded})
	}
	delete(meta, metaKey)
	if len(meta) == 0 {
		delete(envelope.Params, "_meta")
	}
	forward := line
	if len(log) > 0 {
		encoded, err := json.Marshal(envelope)
		if err != nil {
			return base.AgentAdaptResult{Log: log, Forward: []byte{}}
		}
		forward = encoded
	}
	return base.AgentAdaptResult{Forward: forward, Log: log}
}

func groupedToolID(row map[string]any) string {
	ids := make([]string, 4)
	for i, key := range []string{"groupId", "groupedId", "groupedToolCallId", "toolCallId"} {
		ids[i], _ = row[key].(string)
	}
	if result := nativePlan(4, ids...); len(result) == 1 && len(result[0]) == 1 {
		index := result[0][0]
		if index == '-' {
			return ""
		}
		if index >= '0' && index <= '3' {
			return ids[index-'0']
		}
	}
	for _, id := range ids {
		if id != "" {
			return id
		}
	}
	return ""
}
