package network

import (
	"context"
	"crypto/hmac"
	"crypto/sha256"
	"encoding/hex"
	"fmt"
	"net/http"
	"slices"
	"strings"
)

// CrewAttemptID is the prompt's idempotency key and the worker's cancellation fence.
func CrewAttemptID(turn string, attempt int) string {
	return fmt.Sprintf("crew-%x", sha256.Sum256(fmt.Appendf(nil, "%s:%d", turn, attempt)))
}

func isCrewAttemptID(id string) bool {
	digest, ok := strings.CutPrefix(id, "crew-")
	if !ok || len(digest) != 64 || strings.ToLower(digest) != digest {
		return false
	}
	_, err := hex.DecodeString(digest)
	return err == nil
}

const crewDeliveryHeader = "Agentpack-Crew-Delivery"

func (cs *ConversationSession) crewDeliveryProof(secret, token string) string {
	cs.mu.Lock()
	defer cs.mu.Unlock()
	if !cs.canAttestCrewDelivery() {
		return ""
	}
	return signCrewDelivery(secret, token, cs.crewAttempt)
}

func (cs *ConversationSession) crewOriginProof(secret, token, capability string) string {
	cs.mu.Lock()
	defer cs.mu.Unlock()
	if !cs.canAttestCrewDelivery() || !isCrewAttemptID(cs.crewAttempt) ||
		!hmac.Equal([]byte(capability), []byte(crewOriginCapability(secret, token, cs.crewAttempt))) {
		return ""
	}
	return signCrewDelivery(secret, token, cs.crewAttempt)
}

// canAttestCrewDelivery requires cs.mu.
func (cs *ConversationSession) canAttestCrewDelivery() bool {
	return cs.crewPrompting && !cs.crewRevoked && !cs.userCancelled && cs.delivering == 1 && cs.closedErr() == nil
}

func crewOriginCapability(secret, token, attempt string) string {
	mac := hmac.New(sha256.New, []byte(secret))
	_, _ = mac.Write([]byte("agentpack.crew.origin.v1\x00" + token + "\x00" + attempt))
	return hex.EncodeToString(mac.Sum(nil))
}

func signCrewDelivery(secret, token, attempt string) string {
	mac := hmac.New(sha256.New, []byte(secret))
	_, _ = mac.Write([]byte("agentpack.crew.delivery.v1\x00" + token + "\x00" + attempt))
	return attempt + "." + hex.EncodeToString(mac.Sum(nil))
}

func (worker *WorkerHTTP) cancelCrewAttempt(w http.ResponseWriter, r *http.Request) {
	id := r.PathValue("attempt")
	if !isCrewAttemptID(id) {
		http.Error(w, "invalid crew attempt", http.StatusBadRequest)
		return
	}
	cs := worker.conversationSession()
	if cs == nil {
		http.Error(w, "conversation unavailable", http.StatusNotFound)
		return
	}
	pending, err := cs.cancelCrewPrompt(r.Context(), id)
	switch {
	case err != nil:
		event := worker.observe(r.Context(), "cancel_crew_attempt")
		event.Fail(err)
		event.End()
		http.Error(w, "could not cancel crew attempt", http.StatusConflict)
	case pending:
		w.WriteHeader(http.StatusAccepted)
	default:
		w.WriteHeader(http.StatusNoContent)
	}
}

// A 204 acknowledges a drained or durably removed attempt. A 202 asks the caller
// to retry while the attempt still owns the worker, including before its first send.
func (cs *ConversationSession) cancelCrewPrompt(ctx context.Context, id string) (bool, error) {
	cs.queueMu.Lock()
	defer cs.queueMu.Unlock()
	if err := ctx.Err(); err != nil {
		return false, err
	}
	cs.mu.Lock()
	if err := cs.closedErr(); err != nil {
		cs.mu.Unlock()
		return false, err
	}
	if cs.crewAttempt == id {
		cs.crewRevoked = true
		// nextPrompt needs queueMu. A cancel notification cannot cross into the next
		// attempt, even if this prompt returns while the notification is being sent.
		broker, exclusive := cs.broker, cs.crewPrompting && cs.delivering == 1
		if exclusive {
			cs.userCancelled = true
		}
		cs.mu.Unlock()
		if exclusive {
			return true, broker.Cancel(ctx)
		}
		return true, nil
	}
	index := slices.IndexFunc(cs.Queue, func(item QueuedPrompt) bool { return item.ID == id })
	cs.mu.Unlock()
	if _, seen := cs.SeenPrompts[id]; index >= 0 || !seen {
		// Record unseen IDs too. A lost submission response can race a late retry.
		if cs.logDequeued(id, "removed").Seq == 0 {
			return false, ErrSessionEnded
		}
		cs.SeenPrompts[id] = struct{}{}
		if index >= 0 {
			cs.mu.Lock()
			cs.Queue = slices.Delete(cs.Queue, index, index+1)
			cs.mu.Unlock()
		}
	}
	return false, cs.Log.Flush()
}
