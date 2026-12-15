package native

import (
	"bytes"
	"errors"
	"testing"
)

func TestSecretCodec(t *testing.T) {
	checkSecretCodec(t, SecretCodec{}, SecretCodec{})
}

func TestGoSecretProjectionWipesPlaintextOnFailure(t *testing.T) {
	codec := SecretCodec{}
	record := SecretRecord{Table: "mcp_credentials", Account: "fixture-owner", Row: "fixture-row", Revision: 7}
	key := [32]byte{51, 22}
	plaintext := []byte("fixture plaintext")
	envelope, err := codec.Seal(record, &key, plaintext)
	if err != nil {
		t.Fatal(err)
	}
	var temporary []byte
	failure := errors.New("fixture projection failed")
	got, err := codec.openRecord(record, &key, envelope, func(value []byte) error {
		if !bytes.Equal(value, plaintext) {
			t.Error("projection received different plaintext")
		}
		temporary = value // This fixture deliberately inspects the Go buffer after cleanup.
		return failure
	})
	if got != nil || !errors.Is(err, failure) || !bytes.Equal(temporary, make([]byte, len(plaintext))) {
		t.Fatalf("failed projection retained plaintext or hid its error: %v", err)
	}
}

func checkSecretCodec(t *testing.T, writer, reader SecretCodec) {
	t.Helper()
	key := [32]byte{51, 22}
	record := SecretRecord{Table: "agent_credentials", Account: "fake-account", Row: "fake-agent", Revision: 7}
	for _, plaintext := range [][]byte{nil, []byte("fake-token")} {
		envelope, err := writer.Seal(record, &key, plaintext)
		if err != nil {
			t.Fatal(err)
		}
		again, err := writer.Seal(record, &key, plaintext)
		if err != nil || bytes.Equal(again, envelope) {
			t.Fatal("repeated put failed or reused the nonce")
		}
		opened, err := reader.Open(record, &key, envelope)
		if err != nil || !bytes.Equal(opened, plaintext) {
			t.Fatalf("open sealed record: %v", err)
		}
		other := record
		other.Row = "another-fake-agent"
		if _, err := reader.Open(other, &key, envelope); err == nil {
			t.Fatal("opened ciphertext under another row")
		}
		other = record
		other.Revision--
		if _, err := reader.Open(other, &key, envelope); err == nil {
			t.Fatal("opened ciphertext under another revision")
		}
		wrongKey := [32]byte{99}
		for _, unavailable := range []*[32]byte{nil, &wrongKey} {
			if _, err := reader.Open(record, unavailable, envelope); err == nil {
				t.Fatal("opened ciphertext without its key")
			}
		}
		for _, offset := range []int{0, 1, secretHeaderSize, len(envelope) - 1} {
			envelope[offset] ^= 1
			if opened, err := reader.Open(record, &key, envelope); err == nil || len(opened) != 0 {
				t.Fatalf("returned plaintext after tampering at byte %d", offset)
			}
			envelope[offset] ^= 1
		}
		if _, err := reader.Open(record, &key, envelope[:secretHeaderSize]); err == nil {
			t.Fatal("accepted a truncated envelope")
		}
	}
}
