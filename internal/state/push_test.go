package state

import (
	"encoding/json"
	"testing"

	"github.com/olegpustovit/agentpack/internal/native"
)

func TestPushSubscribersFollowRecipientAndNode(t *testing.T) {
	store, err := Open(t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	defer store.Close()
	ctx := t.Context()
	if _, err := store.DB.Exec("INSERT INTO users(email,password_hash,role) VALUES ('owner@x','h','owner'),('member@x','h','member')"); err != nil {
		t.Fatal(err)
	}
	public, err := store.Push().PublicKey(ctx)
	if err != nil || public == "" {
		t.Fatal("public key unavailable", err)
	}
	if again, err := store.Push().PublicKey(ctx); err != nil || again != public {
		t.Fatal("public key changed", err)
	}
	for _, sub := range []struct{ endpoint, email, node string }{{"e1", "owner@x", "n1"}, {"e2", "member@x", "n2"}} {
		var input native.PushSubscription
		if err := json.Unmarshal([]byte(`{"keys":{"p256dh":"p","auth":"a"}}`), &input); err != nil {
			t.Fatal(err)
		}
		input.Endpoint = sub.endpoint
		if err := store.Push().Subscribe(ctx, input, sub.email, public, sub.node); err != nil {
			t.Fatal(err)
		}
	}
	count := func(filter PushFilter) int {
		subs, err := store.Push().Subscribers(ctx, filter)
		if err != nil {
			t.Fatal(err)
		}
		return len(subs)
	}
	none, member := "", "member@x"
	if got := count(PushFilter{}); got != 2 {
		t.Fatal("all", got)
	}
	if got := count(PushFilter{Recipient: &none}); got != 1 {
		t.Fatal("ownerless session reaches owners only", got)
	}
	if got := count(PushFilter{Recipient: &member, Node: "n1"}); got != 0 {
		t.Fatal("node scope", got)
	}
	if ok, err := store.Push().Subscribed(ctx, "n3"); err != nil || ok {
		t.Fatal("n3 subscribed", ok, err)
	}
	if err := store.Push().Unsubscribe(ctx, "e2", "owner@x"); err != nil || count(PushFilter{}) != 2 {
		t.Fatal("another account removed a subscription", err)
	}
	subs, err := store.Push().Subscribers(ctx, PushFilter{Endpoint: "e2"})
	if err != nil || len(subs) != 1 {
		t.Fatal("missing subscription", err)
	}
	if err := store.Push().ForgetGone(ctx, subs[0]); err != nil || count(PushFilter{}) != 1 {
		t.Fatal("forget endpoint", err)
	}
}
