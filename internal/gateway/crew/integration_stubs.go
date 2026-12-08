package crew

import (
	"context"
	"net/http"
)

// Temporary wave-two integration stub. Remove when the wakes land.

type WakeScheduler struct{}

func (*WakeScheduler) Run(ctx context.Context)                         { <-ctx.Done() }
func (*WakeScheduler) Handler(func(*http.Request) string) http.Handler { return http.NotFoundHandler() }
func (*WakeScheduler) OnSessionChange(context.Context, string, string) {}
