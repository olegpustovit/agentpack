package native

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net/http"

	"github.com/SherClockHolmes/webpush-go"
)

const (
	pushMaxKey = 256
	pushTTL    = 60 * 60 // seconds
	// The VAPID subject must be an HTTPS or mailto contact. A gateway's
	// loopback origin would fail Apple Push's validation.
	pushContact = "https://github.com/olegpustovit/agentpack"
)

// PushSubscription is the browser's subscription request. Its key material is
// carried only to the credential store.
type PushSubscription struct {
	Endpoint       string               `json:"endpoint"`
	ExpirationTime *int64               `json:"expirationTime"`
	Keys           PushSubscriptionKeys `json:"keys"`
}

type PushSubscriptionKeys struct{ keys webpush.Keys }

func (k *PushSubscriptionKeys) UnmarshalJSON(body []byte) error {
	return json.Unmarshal(body, &k.keys)
}

func (k PushSubscriptionKeys) Valid() bool {
	return k.keys.P256dh != "" && k.keys.Auth != "" && len(k.keys.P256dh) <= pushMaxKey && len(k.keys.Auth) <= pushMaxKey
}

// Write passes the browser keys to the legacy credential store.
func (k PushSubscriptionKeys) Write(store func(p256dh, auth string) error) error {
	return store(k.keys.P256dh, k.keys.Auth)
}

// GeneratePushKey passes a new VAPID pair to the credential store.
func GeneratePushKey(store func(public, private string) error) error {
	private, public, err := webpush.GenerateVAPIDKeys()
	if err != nil {
		return err
	}
	return store(public, private)
}

// PushDelivery holds a subscription and the VAPID key pair it was made with.
// Only the registered recipient receives the encrypted message.
type PushDelivery struct {
	subscription webpush.Subscription
	public       string
	private      string
}

func NewPushDelivery(endpoint, p256dh, auth, public, private string) PushDelivery {
	return PushDelivery{
		subscription: webpush.Subscription{Endpoint: endpoint, Keys: webpush.Keys{P256dh: p256dh, Auth: auth}},
		public:       public, private: private,
	}
}

// Send reports whether the provider dropped the subscription.
func (d PushDelivery) Send(ctx context.Context, client *http.Client, payload []byte, topic string) (gone bool, err error) {
	if client == nil {
		client = &http.Client{CheckRedirect: func(*http.Request, []*http.Request) error { return http.ErrUseLastResponse }}
	}
	response, err := webpush.SendNotificationWithContext(ctx, payload, &d.subscription, &webpush.Options{
		HTTPClient: client, Subscriber: pushContact, VAPIDPublicKey: d.public, VAPIDPrivateKey: d.private,
		TTL: pushTTL, Urgency: webpush.UrgencyHigh, Topic: topic,
	})
	if err != nil {
		return false, errors.New("push service unreachable")
	}
	defer response.Body.Close()
	_, _ = io.Copy(io.Discard, io.LimitReader(response.Body, 4<<10))
	switch {
	case response.StatusCode == http.StatusNotFound || response.StatusCode == http.StatusGone:
		return true, nil
	case response.StatusCode >= 300:
		// Provider bodies can echo the subscription endpoint or Authorization.
		return false, fmt.Errorf("push service returned HTTP %d", response.StatusCode)
	}
	return false, nil
}
