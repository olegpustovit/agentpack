package network

import (
	"bytes"
	"encoding/hex"
	"encoding/json/jsontext"
	json "encoding/json/v2"
	"errors"
	"io"
	"net/http"
	"net/netip"
	"strings"
)

const crewOriginKey = "space.agentpack/crew-delivery"

// shortcut: the gated relay accepts a single tools/call, until the MCP lifecycle is wired for this lane.
func authorizeCrewToolCall(w http.ResponseWriter, r *http.Request, token string, attest func(token, capability string) string) (string, int) {
	peer, err := netip.ParseAddrPort(r.RemoteAddr)
	if err != nil || !peer.Addr().IsLoopback() || !crewToolCall(r, token) {
		return "", http.StatusForbidden
	}
	for _, options := range r.Header.Values("Connection") {
		for option := range strings.SplitSeq(options, ",") {
			if strings.EqualFold(strings.TrimSpace(option), "Authorization") {
				return "", http.StatusForbidden
			}
		}
	}
	if len(r.Header.Values("Content-Encoding")) != 0 {
		return "", http.StatusUnsupportedMediaType
	}
	const bodyLimit = 1 << 20
	if r.ContentLength > bodyLimit {
		return "", http.StatusRequestEntityTooLarge
	}
	body := http.MaxBytesReader(w, r.Body, bodyLimit)
	raw, err := io.ReadAll(body)
	_ = body.Close()
	if err != nil {
		if _, ok := errors.AsType[*http.MaxBytesError](err); ok {
			return "", http.StatusRequestEntityTooLarge
		}
		return "", http.StatusBadRequest
	}
	var call struct {
		JSONRPC string         `json:"jsonrpc"`
		ID      jsontext.Value `json:"id"`
		Method  string         `json:"method"`
		Params  struct {
			Name      string                    `json:"name"`
			Arguments jsontext.Value            `json:"arguments,omitzero"`
			Meta      map[string]jsontext.Value `json:"_meta,omitempty"`
		} `json:"params"`
	}
	if json.Unmarshal(raw, &call, json.RejectUnknownMembers(true)) != nil ||
		call.JSONRPC != "2.0" || call.Method != "tools/call" || call.Params.Name == "" ||
		(call.ID.Kind() != '"' && call.ID.Kind() != '0') {
		return "", http.StatusBadRequest
	}
	var capability string
	if json.Unmarshal(call.Params.Meta[crewOriginKey], &capability) != nil || len(capability) != 64 || strings.ToLower(capability) != capability {
		return "", http.StatusForbidden
	}
	var digest [32]byte
	if _, err := hex.Decode(digest[:], []byte(capability)); err != nil {
		return "", http.StatusForbidden
	}
	proof := attest(token, capability)
	if proof == "" {
		return "", http.StatusForbidden
	}
	delete(call.Params.Meta, crewOriginKey)
	clean, err := json.Marshal(call)
	if err != nil {
		return "", http.StatusBadRequest
	}
	r.Body = io.NopCloser(bytes.NewReader(clean))
	r.ContentLength = int64(len(clean))
	r.TransferEncoding = nil
	r.Trailer = nil
	r.Header.Del("Content-Length")
	r.Header.Del("Trailer")
	return proof, 0
}
