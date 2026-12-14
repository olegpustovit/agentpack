package mesh

import (
	"context"
	"encoding/json"
	"errors"
	"net/http"
	"net/url"
	"time"

	"github.com/olegpustovit/agentpack/internal/registry"
	"golang.org/x/sync/errgroup"
)

var ErrSavedPackagePeers = errors.New("all enrolled gateways must support saved Library packages")

// CheckSavedPackagePeers rejects a save when an enrolled peer reports no package support.
func CheckSavedPackagePeers(ctx context.Context, library *registry.Store, node string, targetFor func(context.Context, string) (*url.URL, error)) error {
	peers, err := library.ListPeers()
	if err != nil {
		return err
	}
	ctx, cancel := context.WithTimeout(ctx, 5*time.Second)
	defer cancel()
	group, ctx := errgroup.WithContext(ctx)
	group.SetLimit(8)
	client := &http.Client{Transport: Transport, CheckRedirect: func(*http.Request, []*http.Request) error { return http.ErrUseLastResponse }}
	for _, peer := range peers {
		if !peer.Mesh || peer.Node == node {
			continue
		}
		group.Go(func() error {
			target, err := targetFor(ctx, peer.Node)
			if err != nil {
				return nil
			}
			req, err := http.NewRequestWithContext(ctx, http.MethodGet, target.JoinPath("/api/identity").String(), nil)
			if err != nil {
				return ErrSavedPackagePeers
			}
			response, err := client.Do(req)
			if refusesSavedPackages(response, err) {
				return ErrSavedPackagePeers
			}
			return nil
		})
	}
	return group.Wait()
}

// Only a peer that answers can be proven old; an unreachable one (a sleeping laptop) must not block saves.
func refusesSavedPackages(response *http.Response, err error) bool {
	if err != nil {
		return false
	}
	defer response.Body.Close()
	var identity struct {
		SavedPackages bool `json:"saved_packages"`
	}
	return response.StatusCode != http.StatusOK || json.NewDecoder(response.Body).Decode(&identity) != nil || !identity.SavedPackages
}
