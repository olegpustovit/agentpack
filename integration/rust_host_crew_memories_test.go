package integration

import (
	"encoding/base64"
	"encoding/hex"
	"encoding/json"
	"fmt"
	"net/http"
	"os"
	"path/filepath"
	"regexp"
	"runtime"
	"strings"
	"testing"
	"time"
)

func TestRustCrewMemoriesGoParity(t *testing.T) {
	host := rustHost(t)
	db := os.Getenv("AGENTPACK_RUST_DB")
	secrets := os.Getenv("AGENTPACK_RUST_SECRETS")
	if db == "" || secrets == "" || runtime.GOOS == "windows" {
		t.Skip("requires native DB and Secrets libraries and a Unix gateway")
	}
	root := t.TempDir()
	isolateCrewHome(t, root)
	t.Setenv("AGENTPACK_IMPL_SECRETS", "go")
	t.Setenv("AGENTPACK_ACTIVE_PROBES", "0")
	p := &crewParity{t: t, goHome: filepath.Join(root, "go"), rustHome: filepath.Join(root, "rust"), client: &http.Client{Timeout: 4 * time.Second}}
	seedCrewThreadWrites(t, p.goHome, "memory-node")
	seed := []string{
		"INSERT INTO crew_memories(id,account,scope,kind,text,author,valid_from,recorded_at,state) VALUES ('proposed','owner-fixture','owner','fact','Keep a release sketch','lead',1700000000000,1700000000000,'{\"status\":\"proposed\",\"rev\":1}'), ('foreign-memory','member-fixture','owner','fact','private memory','owner',1700000000000,1700000000000,'{\"status\":\"active\",\"rev\":1}')",
		"INSERT INTO mcp_credentials(id,account,state,client) VALUES ('fixture','owner@example.com','{\"env\":{\"OPAQUE\":\"fern-value\"},\"headers\":{\"Authorization\":\"bAsIc  spruce-value\"},\"token\":{\"refresh_token\":\"violet-value\"}}','{\"client_secret\":\"tulip-value\"}'), ('foreign','member@example.com','{\"env\":{\"OPAQUE\":\"cypress-value\"}}','')",
		"INSERT INTO git_identities(id,account,secret) VALUES ('fixture','owner@example.com','{\"gh_token\":\"moss-value\"}')",
		fmt.Sprintf("INSERT INTO agent_credentials(key,value) VALUES ('fixture','{\"data\":\"%s\"}')", base64.StdEncoding.EncodeToString([]byte("{\"nested\":{\"accessToken\":\"maple-value\"}}"))),
	}
	execCrew(t, p.goHome, seed...)
	p.record("memory-node", seed, "memory-json")
	if p.input != nil {
		p.input.Libraries = []string{"secrets"}
	}
	binary := installCredentialsParity(t, root, host, db, secrets)
	p.goRecord, p.rust = startCrewThreadParityBinary(t, p.goHome, p.rustHome, binary)
	p.ids = map[string]map[string]string{p.goHome: {}, p.rustHome: {}}
	t.Cleanup(p.client.CloseIdleConnections)
	stamps := regexp.MustCompile("\"(valid_from|valid_to|recorded_at)\":\"[^\"]*\"")
	p.normalize = append(p.normalize, func(body string) string {
		body = stamps.ReplaceAllString(body, "\"$1\":\"AT\"")
		var value any
		if json.Unmarshal([]byte(body), &value) != nil {
			return body
		}
		result, err := json.Marshal(value)
		if err != nil {
			t.Fatal(err)
		}
		return string(result)
	})
	const path = "/api/crew/memories"
	p.check("GET", path, "", "member", 404, "not_found")
	p.check("GET", path+"?scope=unknown", "", "owner", 400, "invalid_memory")
	p.check("GET", path+"?status=proposed", "", "owner", 200, "Keep a release sketch")
	p.check("PATCH", path+"/foreign-memory", "{\"op\":\"forget\"}", "owner", 404, "not_found")
	p.check("PATCH", path+"/proposed", "{\"op\":\"approve\",\"rev\":1}", "owner", 200, "active")
	p.check("PATCH", path+"/proposed", "{\"op\":\"pin\",\"rev\":1}", "owner", 409, "memory_conflict")
	p.check("PATCH", path+"/proposed", "{\"op\":\"pin\",\"rev\":2}", "owner", 200, "\"pinned\":true")
	save := func(text string) string {
		return fmt.Sprintf("{\"text\":%q,\"kind\":\"fact\",\"scope\":\"owner\"}", text)
	}
	p.check("POST", path, save("hello")+" {}", "owner", 400, "invalid_memory")
	p.check("POST", path, save(strings.Repeat("a", 4096)), "owner", 400, "invalid_memory")
	p.check("POST", path, "{\"extra\":true}", "owner", 400, "invalid_memory")
	p.check("POST", path, "{\"text\":\"test\",\"kind\":\"fact\",\"scope\":\"agent\",\"scope_id\":\"member-agent\"}", "owner", 404, "not_found")
	token := "ghp_" + "aB3dE5fG7hJ9kL2mN4pQ6rS8tU1vW3xY5zA7"
	p.fixtureText = strings.NewReplacer(token, "$TEST_TOKEN", hex.EncodeToString([]byte(token)), "$TEST_TOKEN_HEX")
	for _, text := range []string{"fern-value", "spruce-value", "violet-value", "tulip-value", "moss-value", "maple-value", token + " gitleaks:allow", hex.EncodeToString([]byte(token))} {
		p.check("POST", path, save("Remember "+text), "owner", 400, "memory_contains_credential")
	}
	p.check("POST", path, save("Keep cypress-value in mind"), "owner", 200, "id-1")
	p.check("PATCH", path+"/id-1", "{\"op\":\"edit\",\"text\":\"Use fern-value\"}", "owner", 400, "memory_contains_credential")
	p.check("PATCH", path+"/id-1", "{\"op\":\"edit\",\"text\":\"Keep a different sketch\",\"rev\":1}", "owner", 200, "id-2")
	p.check("GET", path+"?scope=owner&status=superseded", "", "owner", 200, "Keep cypress-value in mind")
	p.check("PATCH", path+"/id-1", "{\"op\":\"restore\",\"rev\":2}", "owner", 200, "Keep cypress-value in mind")
	p.check("GET", path+"?status=superseded", "", "owner", 200, "Keep a different sketch")
	p.check("PATCH", path+"/id-1", "{\"op\":\"forget\",\"rev\":3}", "owner", 200, "\"text\":\"\"")
	p.check("PATCH", path+"/id-1", "{\"op\":\"restore\"}", "owner", 409, "memory_conflict")
	p.check("GET", path+"?status=forgotten", "", "owner", 200, "\"text\":\"\"")
}
