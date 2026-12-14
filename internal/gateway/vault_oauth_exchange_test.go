//go:build linux || darwin

package gateway

import (
	"bytes"
	"context"
	"crypto/sha256"
	"database/sql"
	"encoding/json"
	"errors"
	"io"
	"net/http"
	"net/http/httptest"
	"net/url"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"sync/atomic"
	"testing"

	"github.com/olegpustovit/agentpack/internal/vaultfence"
)

const oauthAttemptA = "a0a0a0a0a0a0a0a0a0a0a0a0"
const oauthAttemptB = "b0b0b0b0b0b0b0b0b0b0b0b0"

func fakeVaultCodeExchange(t *testing.T, dropResponse bool) (func() error, *atomic.Int32) {
	t.Helper()
	var consumed atomic.Int32
	server := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if r.Method != http.MethodPost || r.ParseForm() != nil || r.Form.Get("grant_type") != "authorization_code" || r.Form.Get("code") != "synthetic-one-use-code" {
			t.Error("malformed synthetic authorization-code exchange")
			http.Error(w, "fixture", http.StatusBadRequest)
			return
		}
		if consumed.Add(1) != 1 {
			t.Error("authorization code was offered to the provider again")
			http.Error(w, "already used", http.StatusBadRequest)
			return
		}
		if dropResponse {
			panic(http.ErrAbortHandler)
		}
		_ = json.NewEncoder(w).Encode(map[string]string{"access_token": "synthetic-new-access"})
	}))
	t.Cleanup(server.Close)
	return func() error {
		resp, err := server.Client().PostForm(server.URL, url.Values{"grant_type": {"authorization_code"}, "code": {"synthetic-one-use-code"}})
		if err != nil {
			return err
		}
		defer resp.Body.Close()
		var token struct {
			Access string `json:"access_token"`
		}
		if resp.StatusCode != http.StatusOK || json.NewDecoder(resp.Body).Decode(&token) != nil || token.Access != "synthetic-new-access" {
			return errors.New("synthetic provider returned no token")
		}
		return nil
	}, &consumed
}

func TestVaultAuthorityOAuthExchangeLostResponse(t *testing.T) {
	ctx := t.Context()
	f := startFenceFixture(t)
	a := f.client("a", "a", f.endpoint, f.pin)
	b := f.client("b", "b", f.endpoint, f.pin)
	exchange, consumed := fakeVaultCodeExchange(t, true)
	publish := func(vaultfence.OAuthExchangeReceipt) error {
		t.Error("an ambiguous exchange tried to publish a login")
		return nil
	}
	if err := a.ExchangeOAuthCode(ctx, oauthAttemptA, exchange, publish); !errors.Is(err, vaultfence.ErrOAuthExchangeUnknown) {
		t.Fatalf("lost response did not leave the code exchange unresolved: %v", err)
	}
	f.restart()
	actor, pending, err := f.authority.Load().Pending(ctx)
	if err != nil || actor != "a" || pending.Kind != vaultfence.OAuthExchange || pending.Subject != oauthAttemptA || pending.Phase != vaultfence.Started {
		t.Fatalf("authority did not reopen the started code exchange: %+v %v", pending, err)
	}
	if err := a.ExchangeOAuthCode(ctx, oauthAttemptA, exchange, publish); !errors.Is(err, vaultfence.ErrState) {
		t.Fatalf("same browser attempt could dispatch again: %v", err)
	}
	if err := b.ExchangeOAuthCode(ctx, oauthAttemptB, exchange, publish); !errors.Is(err, vaultfence.ErrBusy) {
		t.Fatalf("a new login passed an uncertain exchange: %v", err)
	}
	if err := a.Cancel(ctx, pending); !errors.Is(err, vaultfence.ErrState) {
		t.Fatalf("a started exchange could be canceled: %v", err)
	}
	if err := a.RecoverOAuthExchange(ctx, oauthAttemptA, func() (vaultfence.OAuthExchangeReceipt, error) {
		return vaultfence.OAuthExchangeReceipt{}, sql.ErrNoRows
	}); !errors.Is(err, sql.ErrNoRows) {
		t.Fatalf("an uncertain provider result cleared the grant without a receipt: %v", err)
	}
	if consumed.Load() != 1 {
		t.Fatalf("provider dispatches = %d, want one", consumed.Load())
	}
}

func TestVaultAuthorityOAuthExchangeChecksReadinessAtEveryBoundary(t *testing.T) {
	for _, tc := range []struct {
		phase string
		block int32
	}{
		{"begin", 1}, {"start", 2}, {"publish", 3},
	} {
		t.Run(tc.phase, func(t *testing.T) {
			ctx := t.Context()
			var checks atomic.Int32
			f := startQualifiedFenceFixture(t, func(_ context.Context, roster []string, _ vaultfence.Reader) error {
				if !slices.Equal(roster, []string{"a", "b", "c"}) || checks.Add(1) >= tc.block {
					return errors.New("synthetic peer became unavailable")
				}
				return nil
			})
			a := f.client("a", "a", f.endpoint, f.pin)
			exchange, consumed := fakeVaultCodeExchange(t, false)
			err := a.ExchangeOAuthCode(ctx, oauthAttemptA, exchange, func(vaultfence.OAuthExchangeReceipt) error {
				t.Error("publication bypassed readiness")
				return nil
			})
			if !errors.Is(err, vaultfence.ErrUnavailable) || checks.Load() != tc.block {
				t.Fatalf("readiness failure did not stop at %s: %v", tc.phase, err)
			}
			_, pending, err := f.authority.Load().Pending(ctx)
			if tc.block == 3 {
				if consumed.Load() != 1 || err != nil || pending.Phase != vaultfence.Started {
					t.Fatalf("readiness loss after dispatch did not preserve the pending grant: %+v %v", pending, err)
				}
			} else if consumed.Load() != 0 || !errors.Is(err, sql.ErrNoRows) {
				t.Fatalf("readiness loss before dispatch contacted the provider or left a reservation: %+v %v", pending, err)
			}
		})
	}
}

func TestVaultAuthorityOAuthExchangeLostStartAcknowledgment(t *testing.T) {
	ctx := t.Context()
	f := startFenceFixture(t)
	server := f.server(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		body, err := io.ReadAll(r.Body)
		if err != nil {
			http.Error(w, "fixture", http.StatusBadRequest)
			return
		}
		r.Body = io.NopCloser(bytes.NewReader(body))
		handler := f.authority.Load().QualifiedHandler(f.verifyRollout)
		if bytes.Contains(body, []byte(`"Action":"start"`)) {
			reply := httptest.NewRecorder()
			handler.ServeHTTP(reply, r)
			if reply.Code != http.StatusOK {
				t.Errorf("the start did not commit: %d", reply.Code)
			}
			http.Error(w, "synthetic lost acknowledgment", http.StatusServiceUnavailable)
			return
		}
		handler.ServeHTTP(w, r)
	}))
	a := f.client("a", "a", server.URL, sha256.Sum256(server.TLS.Certificates[0].Leaf.RawSubjectPublicKeyInfo))
	exchange, consumed := fakeVaultCodeExchange(t, false)
	publish := func(vaultfence.OAuthExchangeReceipt) error {
		t.Error("published without a start acknowledgment")
		return nil
	}
	if err := a.ExchangeOAuthCode(ctx, oauthAttemptA, exchange, publish); !errors.Is(err, vaultfence.ErrUnavailable) {
		t.Fatalf("expected the start acknowledgment to be lost: %v", err)
	}
	f.restart()
	_, pending, err := f.authority.Load().Pending(ctx)
	if err != nil || pending.Phase != vaultfence.Started {
		t.Fatalf("lost acknowledgment cleared the durable grant: %v %v", pending, err)
	}
	if err := a.ExchangeOAuthCode(ctx, oauthAttemptA, exchange, publish); !errors.Is(err, vaultfence.ErrState) || consumed.Load() != 0 {
		t.Fatalf("lost start acknowledgment permitted provider dispatch: %v", err)
	}
}

func TestVaultAuthorityOAuthExchangeRecoversOnlyMatchingReceipt(t *testing.T) {
	ctx := t.Context()
	f := startFenceFixture(t)
	a := f.client("a", "a", f.endpoint, f.pin)
	b := f.client("b", "b", f.endpoint, f.pin)
	exchange, consumed := fakeVaultCodeExchange(t, false)
	path := filepath.Join(t.TempDir(), "synthetic-commit.json")
	type committedLogin struct {
		Sealed  string
		Receipt vaultfence.OAuthExchangeReceipt
	}
	const sealedFixture = "opaque-synthetic-ciphertext"
	publish := func(receipt vaultfence.OAuthExchangeReceipt) error {
		data, err := json.Marshal(committedLogin{Sealed: sealedFixture, Receipt: receipt})
		if err != nil {
			return err
		}
		return os.WriteFile(path, data, 0600)
	}
	loadCommitted := func() (vaultfence.OAuthExchangeReceipt, error) {
		data, err := os.ReadFile(path)
		if err != nil {
			return vaultfence.OAuthExchangeReceipt{}, err
		}
		var commit committedLogin
		if err := json.Unmarshal(data, &commit); err != nil || commit.Sealed != sealedFixture {
			return vaultfence.OAuthExchangeReceipt{}, errors.New("synthetic local receipt has no matching sealed login")
		}
		return commit.Receipt, nil
	}
	f.dropFinish.Store(true)
	if err := a.ExchangeOAuthCode(ctx, oauthAttemptA, exchange, publish); !errors.Is(err, vaultfence.ErrUnavailable) {
		t.Fatalf("lost finish did not leave the local receipt recoverable: %v", err)
	}
	f.restart()
	f.dropFinish.Store(false)
	if err := a.RecoverOAuthExchange(ctx, oauthAttemptB, loadCommitted); !errors.Is(err, vaultfence.ErrState) {
		t.Fatalf("receipt was usable for a different login: %v", err)
	}
	if err := b.RecoverOAuthExchange(ctx, oauthAttemptA, loadCommitted); !errors.Is(err, vaultfence.ErrState) {
		t.Fatalf("receipt was usable from a different machine: %v", err)
	}
	if err := a.RecoverOAuthExchange(ctx, oauthAttemptA, func() (vaultfence.OAuthExchangeReceipt, error) {
		receipt, err := loadCommitted()
		receipt.Epoch++
		return receipt, err
	}); !errors.Is(err, vaultfence.ErrState) {
		t.Fatalf("receipt was usable for a different authority epoch: %v", err)
	}
	for range 2 {
		if err := a.RecoverOAuthExchange(ctx, oauthAttemptA, loadCommitted); err != nil {
			t.Fatalf("matching receipt could not complete idempotently: %v", err)
		}
	}
	if _, _, err := f.authority.Load().Pending(ctx); !errors.Is(err, sql.ErrNoRows) {
		t.Fatalf("receipt recovery did not release the authority: %v", err)
	}
	if err := a.ExchangeOAuthCode(ctx, oauthAttemptA, exchange, publish); !errors.Is(err, vaultfence.ErrState) || consumed.Load() != 1 {
		t.Fatalf("receipt replay reopened the code exchange: %v", err)
	}
	duplicate := vaultfence.NewOperation(vaultfence.OAuthExchange, oauthAttemptA, 0)
	if _, err := a.Begin(ctx, duplicate); !errors.Is(err, vaultfence.ErrDenied) {
		t.Fatalf("caller could use a second operation ID for the same attempt: %v", err)
	}
	if err := a.ExchangeOAuthCode(ctx, strings.Repeat("z", 24), exchange, publish); !errors.Is(err, vaultfence.ErrDenied) {
		t.Fatalf("arbitrary provider text was accepted as an attempt ID: %v", err)
	}
	if count := consumed.Load(); count != 1 {
		t.Fatalf("provider dispatches = %d, want one", count)
	}
}
