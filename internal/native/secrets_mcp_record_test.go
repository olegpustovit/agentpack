package native

import "testing"

func TestMCPStaticRecordKeepsLegacyWire(t *testing.T) {
	checkMCPStaticRecord(t, SecretCodec{}, SecretCodec{})
}

func checkMCPStaticRecord(t *testing.T, writer, reader SecretCodec) {
	t.Helper()
	record := SecretRecord{Table: "mcp_credentials", Account: "fixture@example.test", Row: "fixture", Revision: 1}
	key := [32]byte{37, 91}
	for _, wire := range []string{
		`{"client":{"client_id":"","auth_url":"","token_url":""},"state":{"generation":3,"status":"connected","headers":{"X-Fixture":"fixture-header"},"updated_at":"0001-01-01T00:00:00Z"}}`,
		`{"client":{"client_id":"","auth_url":"","token_url":""},"state":{"generation":3,"status":"connected","env":{"FIXTURE_ENV":"fixture-env"},"updated_at":"0001-01-01T00:00:00Z"}}`,
		`{"client":{"client_id":"","auth_url":"","token_url":""},"state":{"generation":3,"status":"connected","updated_at":"0001-01-01T00:00:00Z"}}`,
	} {
		sealed, err := writer.Seal(record, &key, []byte(wire))
		if err != nil {
			t.Fatal(err)
		}
		payload, err := reader.OpenMCPRecord(record, &key, sealed)
		if err != nil {
			t.Fatal(err)
		}
		sealed, err = reader.SealMCPRecord(record, &key, payload)
		if err != nil {
			t.Fatal(err)
		}
		plain, err := writer.Open(record, &key, sealed)
		if err != nil || string(plain) != wire {
			t.Fatalf("static MCP record wire differs from legacy fixture: %v", err)
		}
	}
}

func TestCheckLegacyMCPConversion(t *testing.T) {
	client := `{"client_id":"cid","auth_url":"https://a","token_url":"https://t","auth_style":2,"issuer":"https://iss"}`
	state := `{"generation":2,"status":"connected","token":{"access_token":"at","refresh_token":"rt","expiry":"2026-12-20T00:00:00Z"}}`
	meta, err := CheckLegacyMCPConversion(client, state)
	if err != nil || !meta.Convertible || meta.Generation != 2 || meta.Status != "connected" || meta.Issuer != "https://iss" || meta.ExpiresAt.IsZero() {
		t.Fatalf("unexpected convertible metadata: meta=%+v err=%v", meta, err)
	}
	for _, tc := range []struct{ name, client, state string }{
		{"auto auth style", `{"auth_style":0}`, state},
		{"missing refresh token", client, `{"generation":2,"status":"connected","token":{"access_token":"at"}}`},
		{"zero generation", client, `{"generation":0,"status":"connected","token":{"refresh_token":"rt"}}`},
		{"static env", "", `{"generation":1,"status":"connected","env":{"K":"V"}}`},
	} {
		meta, err := CheckLegacyMCPConversion(tc.client, tc.state)
		if err != nil || meta.Convertible {
			t.Errorf("%s: convertible=%t err=%v", tc.name, meta.Convertible, err)
		}
	}
	if _, err := CheckLegacyMCPConversion("{bad", state); err == nil {
		t.Fatal("accepted invalid client JSON")
	}
	if _, err := CheckLegacyMCPConversion(client, "{bad"); err == nil {
		t.Fatal("accepted invalid state JSON")
	}
}
