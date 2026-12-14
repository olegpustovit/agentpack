package native

import (
	"encoding/hex"
	"encoding/json"
	"testing"
)

func TestSecretWritePreflight(t *testing.T) {
	key := [32]byte{8, 9}
	local := MeshSecretCapability(&key, true)
	envelope, err := (SecretCodec{}).Seal(SecretRecord{Table: "test", Account: "test", Row: "test"}, &key, nil)
	if err != nil {
		t.Fatal(err)
	}
	if local.Version != envelope[0] || local.KeyID != hex.EncodeToString(envelope[1:secretHeaderSize]) {
		t.Fatal("advertisement does not match the envelope")
	}
	wire, err := json.Marshal(local)
	if err != nil || string(wire) != "{\"version\":1,\"key_id\":\""+local.KeyID+"\"}" {
		t.Fatal("unexpected peer capability encoding")
	}
	if ready := MeshSecretCapability(&key, false); ready != (SecretCapability{}) {
		t.Fatal("advertised readiness without a configured reader")
	}
	if ready := MeshSecretCapability(nil, true); ready != (SecretCapability{}) {
		t.Fatal("advertised readiness without a key")
	}
	enrolled := []string{"first", "second"}
	verified := map[string]SecretCapability{"first": local, "second": local}
	if err := CheckSecretWritePreflight(local, enrolled, verified); err != nil {
		t.Fatal(err)
	}
	if err := CheckSecretWritePreflight(local, append(enrolled, "new"), verified); err == nil {
		t.Fatal("accepted an enrolled peer without a verified handshake")
	}
	otherKey := [32]byte{10}
	for _, capability := range []SecretCapability{
		{}, MeshSecretCapability(&otherKey, true), {Version: 2, KeyID: local.KeyID},
	} {
		verified["second"] = capability
		if err := CheckSecretWritePreflight(local, enrolled, verified); err == nil {
			t.Fatal("accepted an incompatible peer")
		}
	}
	if err := CheckSecretWritePreflight(SecretCapability{}, nil, nil); err == nil {
		t.Fatal("accepted an unready local reader")
	}
}
