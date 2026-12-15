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

	"github.com/modelcontextprotocol/go-sdk/jsonrpc"
)

const crewOriginKey = "space.agentpack/crew-delivery"

func authorizeCrewMCP(w http.ResponseWriter, r *http.Request, token string, attest func(token, capability string) string) (string, int, jsontext.Value) {
	peer, err := netip.ParseAddrPort(r.RemoteAddr)
	if err != nil || !peer.Addr().IsLoopback() || !chatToolsAuthenticated(r, token) {
		return "", http.StatusForbidden, nil
	}
	if r.Method != http.MethodPost {
		w.Header().Set("Allow", http.MethodPost)
		return "", http.StatusMethodNotAllowed, nil
	}
	for _, options := range r.Header.Values("Connection") {
		for option := range strings.SplitSeq(options, ",") {
			if strings.EqualFold(strings.TrimSpace(option), "Authorization") {
				return "", http.StatusForbidden, nil
			}
		}
	}
	if len(r.Header.Values("Content-Encoding")) != 0 {
		return "", http.StatusUnsupportedMediaType, nil
	}
	const bodyLimit = 1 << 20
	if r.ContentLength > bodyLimit {
		return "", http.StatusRequestEntityTooLarge, nil
	}
	body := http.MaxBytesReader(w, r.Body, bodyLimit)
	raw, err := io.ReadAll(body)
	_ = body.Close()
	if err != nil {
		if _, ok := errors.AsType[*http.MaxBytesError](err); ok {
			return "", http.StatusRequestEntityTooLarge, nil
		}
		return "", http.StatusBadRequest, nil
	}
	var call struct {
		JSONRPC string         `json:"jsonrpc"`
		ID      jsontext.Value `json:"id,omitzero"`
		Method  string         `json:"method"`
		Params  jsontext.Value `json:"params,omitzero"`
	}
	if json.Unmarshal(raw, &call, json.RejectUnknownMembers(true)) != nil || call.JSONRPC != "2.0" {
		return "", http.StatusBadRequest, nil
	}
	hasID := call.ID.Kind() == '"' || call.ID.Kind() == '0'
	var proof string
	switch call.Method {
	case "tools/call":
		var params struct {
			Name      string                    `json:"name"`
			Arguments jsontext.Value            `json:"arguments,omitzero"`
			Meta      map[string]jsontext.Value `json:"_meta,omitempty"`
		}
		if !hasID || json.Unmarshal(call.Params, &params, json.RejectUnknownMembers(true)) != nil || params.Name == "" {
			return "", http.StatusBadRequest, nil
		}
		var capability string
		if json.Unmarshal(params.Meta[crewOriginKey], &capability) != nil || len(capability) != 64 || strings.ToLower(capability) != capability {
			return "", http.StatusForbidden, call.ID
		}
		var digest [32]byte
		if _, err := hex.Decode(digest[:], []byte(capability)); err != nil {
			return "", http.StatusForbidden, call.ID
		}
		proof = attest(token, capability)
		if proof == "" {
			return "", http.StatusForbidden, call.ID
		}
		delete(params.Meta, crewOriginKey)
		call.Params, err = json.Marshal(params)
		if err == nil {
			raw, err = json.Marshal(call)
		}
		if err != nil {
			return "", http.StatusBadRequest, nil
		}
	case "initialize", "notifications/initialized", "tools/list", "ping":
		if call.Method == "notifications/initialized" {
			if len(call.ID) != 0 {
				return "", http.StatusBadRequest, nil
			}
		} else if !hasID {
			return "", http.StatusBadRequest, nil
		}
		if len(call.Params) != 0 {
			var params map[string]jsontext.Value
			if call.Params.Kind() != '{' || json.Unmarshal(call.Params, &params) != nil {
				return "", http.StatusBadRequest, nil
			}
			for key, value := range params {
				if !strings.EqualFold(key, "_meta") {
					continue
				}
				var meta map[string]jsontext.Value
				if key != "_meta" || value.Kind() != '{' || json.Unmarshal(value, &meta) != nil {
					return "", http.StatusBadRequest, nil
				}
				if _, present := meta[crewOriginKey]; present {
					return "", http.StatusBadRequest, nil
				}
			}
		}
	default:
		return "", http.StatusBadRequest, nil
	}
	r.Body = io.NopCloser(bytes.NewReader(raw))
	r.ContentLength = int64(len(raw))
	r.TransferEncoding = nil
	r.Trailer = nil
	r.Header.Del("Content-Length")
	r.Header.Del("Trailer")
	return proof, 0, nil
}

const crewToolDenied = "crew tool call denied"

func writeCrewToolDenial(w http.ResponseWriter, status int, id jsontext.Value) {
	if len(id) != 0 {
		// The Go SDK keeps the transport open for an HTTP error with a JSON-RPC error body.
		body, err := json.Marshal(struct {
			JSONRPC string         `json:"jsonrpc"`
			ID      jsontext.Value `json:"id"`
			Error   jsonrpc.Error  `json:"error"`
		}{"2.0", id, jsonrpc.Error{Code: -32000, Message: crewToolDenied}})
		if err == nil {
			w.Header().Set("Content-Type", "application/json")
			w.WriteHeader(status)
			_, _ = w.Write(body)
			return
		}
	}
	http.Error(w, crewToolDenied, status)
}
