package integration

import "testing"

// TestRustCrewAnswerGoParity answers an open question and continues a capped chain on both gateways.
func TestRustCrewAnswerGoParity(t *testing.T) {
	const node = "fixture-answer"
	seed := []string{
		`INSERT INTO crew_members(thread_id,agent_id,account,spec) VALUES('legacy','peer','owner-fixture','{"active":true,"joined_seq":2,"rev":1}')`,
		`INSERT INTO crew_items(thread_id,seq,id,account,at,author_kind,author_id,kind,body,op_id) VALUES('legacy',6,'fixture-question','owner-fixture',1700000000457,'agent','peer','question','{"question":"Ship it?"}','question:waiting')`,
		`INSERT INTO crew_turns(id,account,thread_id,agent_id,trigger_seq,chain_root,chain_depth,execution) VALUES('waiting','owner-fixture','legacy','peer',5,'waiting',1,'{"status":"needs_you","rev":1}')`,
		`INSERT INTO crew_turns(id,account,thread_id,agent_id,trigger_seq,chain_root,chain_depth,execution) VALUES('capped','owner-fixture','legacy','lead',5,'capped',4,'{"status":"completed","rev":2}')`,
		`INSERT INTO crew_items(thread_id,seq,id,account,at,author_kind,kind,body,targets,op_id) VALUES('legacy',7,'fixture-cap','owner-fixture',1700000000458,'system','notice','{"to":"peer","from":"lead","objective":"Check <it>","mode":"handoff","turn_id":"capped","extra":true}','["peer"]','cap:capped')`,
	}
	p := startCrewParity(t, node, func(home string) { execCrew(t, home, seed...) })
	p.record(node, seed, "run-status")
	p.normalize = append(p.normalize, hideCrewRunStatus)
	check := p.check
	const answer = "/api/crew/threads/legacy/items/6/answer"
	check("POST", answer, `{"op_id":"a1","value":"yes"}`, "member", 404, `{"error":"not_found"}`)
	for _, invalid := range []string{`{"op_id":"a:1","value":"yes"}`, `{"op_id":"a1","value":" "}`, `{"op_id":" a1","value":"yes"}`, `{"op_id":"a1","value":"yes"} {}`} {
		check("POST", answer, invalid, "owner", 400, `{"error":"invalid_request"}`)
	}
	check("POST", "/api/crew/threads/legacy/items/0/answer", `{"op_id":"a1","value":"yes"}`, "owner", 400, `{"error":"invalid_request"}`)
	check("POST", "/api/crew/threads/legacy/items/5/answer", `{"op_id":"a1","value":"yes"}`, "owner", 404, `{"error":"not_found"}`)
	check("POST", "/api/crew/threads/legacy/items/99/answer", `{"op_id":"a1","value":"yes"}`, "owner", 404, `{"error":"not_found"}`)
	check("POST", answer, `{"op_id":"a1","value":"Yes <now>"}`, "owner", 200, `"kind":"answer"`)
	check("POST", answer, `{"op_id":"a1","value":"Yes <now>"}`, "owner", 200, `"agent_id":"peer"`)
	check("POST", answer, `{"op_id":"a1","value":"changed"}`, "owner", 409, `{"error":"conflict"}`)
	check("POST", answer, `{"op_id":"a2","value":"again"}`, "owner", 409, `{"error":"conflict"}`)
	check("POST", "/api/crew/threads/legacy/continue", "", "owner", 200, `"kind":"handoff"`)
	check("POST", "/api/crew/threads/legacy/continue", "", "owner", 200, `"op_id":"continue:fixture-cap"`)
	check("POST", "/api/crew/threads/foreign/continue", "", "owner", 404, `{"error":"not_found"}`)
	check("GET", "/api/crew/threads/legacy/items", "", "owner", 200, `"high_water":9`)
}
