package integration

import (
	"strings"
	"testing"
)

// TestRustCrewAgentsGoParity drives the same Crew agent edits through Go and Rust.
func TestRustCrewAgentsGoParity(t *testing.T) {
	const node = "fixture-agents"
	p := startCrewParity(t, node, nil)
	p.record(node, nil)
	check := p.check
	const agents = "/api/crew/agents"
	check("GET", agents, "", "", 401, "login required")
	check("GET", agents, "", "member", 404, `{"error":"not_found"}`)
	check("GET", agents, "", "owner", 200, `"workspace":{"node":"fixture-agents","path":"HOME/crew/agents/lead"}`)
	for _, invalid := range []string{
		`{}`, `{"job":" "}`, `{"job":"j","id":"chosen"}`, `{"job":"j","seed":"abc"}`, `{"job":"j","seed":1.5}`,
		`{"job":"j","harness":"nope"}`, `{"job":"j","builds":"maybe"}`, `{"job":"j","builds_max":-1}`,
		`{"job":"j","connectors":["missing"]}`, `{"job":"j","model":" spaced"}`, `{"job":"j","rev":1}`,
		`{"job":"j","retired_at":5}`, `{"job":"j","handles":["a","b","c","d","e","f"]}`, `{"job":"j"} {}`, `[]`,
		`{"job":"` + strings.Repeat("x", 8<<10) + `"}`,
	} {
		check("POST", agents, invalid, "owner", 400, `{"error":"invalid_request"}`)
	}
	check("POST", agents, `{"job":"j"}`, "member", 404, `{"error":"not_found"}`)
	check("POST", agents, `{"JOB":"Review <code>","seed":3,"harness":"agent","traits":{ "tone" : "calm" },"handles":null,"projects":[null]}`, "owner", 200, `"name":"Fern"`)
	check("POST", agents, `{"job":"j","seed":"3","exclude_machines":["m"],"connectors":[]}`, "cli", 200, `"name":"Otis"`)
	check("POST", agents, `{"job":"j","seed":null,"name":"Named","builds":"auto","builds_max":0}`, "owner", 200, `"seed":0`)
	check("PATCH", agents+"/missing", `{"rev":1}`, "owner", 404, `{"error":"not_found"}`)
	check("PATCH", agents+"/id-1", `{"name":"x"}`, "owner", 400, `{"error":"invalid_request"}`)
	check("PATCH", agents+"/id-1", `{"rev":2}`, "owner", 409, `{"error":"conflict"}`)
	check("PATCH", agents+"/id-1", `{"rev":1,"name":" "}`, "owner", 400, `{"error":"invalid_request"}`)
	check("PATCH", agents+"/id-1", `{"Rev":1,"NAME":"Renamed","instructions":"Be brief","id":"ignored","created_at":1}`, "owner", 200, `"rev":2`)
	check("DELETE", agents+"/id-1", "", "owner", 204, "")
	check("DELETE", agents+"/id-1", "", "owner", 204, "")
	check("PATCH", agents+"/id-1", `{"rev":3}`, "owner", 409, `{"error":"conflict"}`)
	check("DELETE", agents+"/missing", "", "owner", 404, `{"error":"not_found"}`)
	check("GET", agents, "", "cli", 200, `"retired_at":"AT"`)
}
