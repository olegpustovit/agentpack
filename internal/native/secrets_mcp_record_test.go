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
