package native

import (
	"context"
	"io"
	"sync"
	"unicode/utf8"

	"github.com/zricethezav/gitleaks/v8/detect"
	"github.com/zricethezav/gitleaks/v8/logging"
)

var credentialDetector = sync.OnceValues(func() (*detect.Detector, error) {
	// Upstream trace logging can contain the raw match before report redaction.
	logging.Logger = logging.Logger.Output(io.Discard)
	d, err := detect.NewDetectorDefaultConfig()
	if err != nil {
		return nil, err
	}
	d.IgnoreGitleaksAllow = true
	d.Redact = 100
	d.MaxDecodeDepth = 1
	return d, nil
})

// ScreenCredentialText detects default gitleaks credentials in a fragment without a path.
func (c SecretCodec) ScreenCredentialText(ctx context.Context, value string) (bool, error) {
	if err := ctx.Err(); err != nil {
		return false, err
	}
	if c.credentialScreen != nil && len(value) <= 32*1024 && utf8.ValidString(value) {
		match, err := c.credentialScreen(value)
		if err != nil {
			return false, err
		}
		return match, ctx.Err()
	}
	d, err := credentialDetector()
	if err != nil {
		return false, err
	}
	return len(d.DetectContext(ctx, detect.Fragment{Raw: value})) != 0, ctx.Err()
}
