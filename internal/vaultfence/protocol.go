package vaultfence

import (
	"bytes"
	"context"
	"crypto/sha256"
	"crypto/tls"
	"encoding/json"
	"errors"
	"io"
	"net/http"
	"net/url"
	"time"
)

var ErrUnavailable = errors.New("vault authority is unavailable")

type command struct {
	Action    string
	Actor     string
	Epoch     int64
	Operation Operation
	Reader    Reader
}

type response struct {
	Authority string
	Grant     Grant
	Error     string
}

// QualifiedHandler serves a dedicated mTLS listener. Secret operations require
// fresh proof for the complete roster before reservation, dispatch and publication.
func (a *Authority) QualifiedHandler(verify func(context.Context, []string, Reader) error) http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) { a.serveHTTP(w, r, verify) })
}

func (a *Authority) serveHTTP(w http.ResponseWriter, r *http.Request, verify func(context.Context, []string, Reader) error) {
	if r.Method != http.MethodPost || r.URL.Path != "/vault-fence" {
		http.NotFound(w, r)
		return
	}
	if r.TLS == nil || len(r.TLS.VerifiedChains) == 0 || len(r.TLS.VerifiedChains[0]) == 0 {
		http.Error(w, "verified member certificate required", http.StatusForbidden)
		return
	}
	actor := r.TLS.VerifiedChains[0][0].Subject.CommonName
	var cmd command
	decoder := json.NewDecoder(http.MaxBytesReader(w, r.Body, 4096))
	decoder.DisallowUnknownFields()
	if err := decoder.Decode(&cmd); err != nil {
		http.Error(w, "invalid authority request", http.StatusBadRequest)
		return
	}
	if err := decoder.Decode(new(any)); err != io.EOF {
		http.Error(w, "invalid authority request", http.StatusBadRequest)
		return
	}
	result := response{Authority: a.id}
	if cmd.Actor != actor {
		http.Error(w, "authority principal mismatch", http.StatusForbidden)
		return
	}
	var err error
	secretOperation := cmd.Operation.Kind == Write || cmd.Operation.Kind == Rotation || cmd.Operation.Kind == OAuthExchange
	switch cmd.Action {
	case "begin":
		var epoch int64
		if secretOperation {
			epoch, err = a.verifyRollout(r.Context(), actor, cmd.Reader, verify)
		}
		if err == nil {
			result.Grant, err = a.begin(r.Context(), actor, cmd.Operation, cmd.Reader, epoch)
		}
	case "serve":
		err = a.serve(r.Context(), actor, cmd.Operation.Subject, cmd.Reader)
	default:
		if secretOperation && (cmd.Action == "start" || cmd.Action == "authorize") {
			var epoch int64
			epoch, err = a.verifyRollout(r.Context(), actor, cmd.Reader, verify)
			if err == nil && epoch != cmd.Epoch {
				err = ErrState
			}
		}
		if err == nil {
			result.Grant, err = a.transition(r.Context(), actor, cmd.Operation, cmd.Epoch, cmd.Action)
		}
	}
	status := http.StatusOK
	switch {
	case errors.Is(err, ErrDenied):
		status, result.Error = http.StatusForbidden, "denied"
	case errors.Is(err, ErrBusy):
		status, result.Error = http.StatusConflict, "busy"
	case errors.Is(err, ErrState):
		status, result.Error = http.StatusConflict, "state"
	case err != nil:
		status, result.Error = http.StatusServiceUnavailable, "unavailable"
	}
	w.Header().Set("Content-Type", "application/json")
	w.Header().Set("Cache-Control", "no-store")
	w.WriteHeader(status)
	_ = json.NewEncoder(w).Encode(result)
}

type Client struct {
	endpoint string
	id       string
	actor    string
	pin      [32]byte
	reader   Reader
	http     *http.Client
}

// NewClient pins the authority's TLS public key independently of the member's
// account and issuing CA. TLS hostname and CA verification remain required.
func NewClient(endpoint, id, actor string, reader Reader, base *tls.Config, pin [32]byte) (*Client, error) {
	target, err := url.Parse(endpoint)
	if err != nil || target.Scheme != "https" || target.Host == "" || target.User != nil || id == "" || !validID(actor) || base == nil || base.InsecureSkipVerify || pin == ([32]byte{}) {
		return nil, ErrDenied
	}
	target.Path = "/vault-fence"
	target.RawPath = ""
	target.RawQuery = ""
	target.Fragment = ""
	cfg := base.Clone()
	verify := cfg.VerifyConnection
	cfg.VerifyConnection = func(cs tls.ConnectionState) error {
		if len(cs.VerifiedChains) == 0 || len(cs.PeerCertificates) == 0 || sha256.Sum256(cs.PeerCertificates[0].RawSubjectPublicKeyInfo) != pin {
			return ErrDenied
		}
		if verify != nil {
			return verify(cs)
		}
		return nil
	}
	transport := &http.Transport{TLSClientConfig: cfg}
	client := &http.Client{Transport: transport, Timeout: 5 * time.Second, CheckRedirect: func(*http.Request, []*http.Request) error { return http.ErrUseLastResponse }}
	return &Client{endpoint: target.String(), id: id, actor: actor, pin: pin, reader: reader, http: client}, nil
}

func (c *Client) Pin() [32]byte  { return c.pin }
func (c *Client) Actor() string  { return c.actor }
func (c *Client) ID() string     { return c.id }
func (c *Client) Reader() Reader { return c.reader }

func (c *Client) Begin(ctx context.Context, op Operation) (Grant, error) {
	return c.call(ctx, "begin", op, 0)
}
func (c *Client) Start(ctx context.Context, g Grant) error {
	_, err := c.call(ctx, "start", g.Operation, g.Epoch)
	return err
}
func (c *Client) Authorize(ctx context.Context, g Grant) error {
	_, err := c.call(ctx, "authorize", g.Operation, g.Epoch)
	return err
}
func (c *Client) Finish(ctx context.Context, g Grant) error {
	_, err := c.call(ctx, "finish", g.Operation, g.Epoch)
	return err
}
func (c *Client) Cancel(ctx context.Context, g Grant) error {
	_, err := c.call(ctx, "cancel", g.Operation, g.Epoch)
	return err
}
func (c *Client) Status(ctx context.Context, op Operation) (Grant, error) {
	return c.call(ctx, "status", op, 0)
}
func (c *Client) Serve(ctx context.Context, peer string) error {
	_, err := c.call(ctx, "serve", Operation{Subject: peer}, 0)
	return err
}

// Run holds an authority operation over a local mutation. An error after Start
// leaves it unresolved. The caller must reconcile it before releasing it.
func (c *Client) Run(ctx context.Context, op Operation, write func() error) error {
	g, err := c.Begin(ctx, op)
	if err != nil {
		return err
	}
	if err := c.Start(ctx, g); err != nil {
		return errors.Join(err, c.Cancel(ctx, g))
	}
	if err := write(); err != nil {
		return err
	}
	return c.Finish(ctx, g)
}

func (c *Client) call(ctx context.Context, action string, op Operation, epoch int64) (Grant, error) {
	payload, err := json.Marshal(command{Action: action, Actor: c.actor, Epoch: epoch, Operation: op, Reader: c.reader})
	if err != nil {
		return Grant{}, err
	}
	req, err := http.NewRequestWithContext(ctx, http.MethodPost, c.endpoint, bytes.NewReader(payload))
	if err != nil {
		return Grant{}, err
	}
	// Do not let the transport retry a dispatched operation on a reused connection.
	req.GetBody = nil
	req.Close = true
	resp, err := c.http.Do(req)
	if err != nil {
		return Grant{}, ErrUnavailable
	}
	defer resp.Body.Close()
	var result response
	if json.NewDecoder(io.LimitReader(resp.Body, 4096)).Decode(&result) != nil || result.Authority != c.id {
		return Grant{}, ErrUnavailable
	}
	if resp.StatusCode != http.StatusOK {
		switch result.Error {
		case "denied":
			return Grant{}, ErrDenied
		case "busy":
			return Grant{}, ErrBusy
		case "state":
			return Grant{}, ErrState
		default:
			return Grant{}, ErrUnavailable
		}
	}
	if action != "serve" && (result.Grant.Operation != op || result.Grant.Epoch <= 0 || epoch != 0 && result.Grant.Epoch != epoch) {
		return Grant{}, ErrState
	}
	return result.Grant, nil
}
