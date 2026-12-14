package vaultfence

import (
	"context"
	"encoding/hex"
	"errors"
	"strings"
	"time"
)

var ErrOAuthExchangeUnknown = errors.New("staged OAuth exchange has an unknown provider outcome")

// OAuthExchangeReceipt identifies the grant that published a sealed login. The
// gateway must persist it in the same transaction as the sealed credential.
type OAuthExchangeReceipt struct {
	Actor     string
	Operation string
	Epoch     int64
}

func oauthExchangeOperation(loginID string) (Operation, error) {
	// Use the browser attempt's random public ID, never its state or code.
	if len(loginID) != 24 || strings.ToLower(loginID) != loginID {
		return Operation{}, ErrDenied
	}
	if _, err := hex.DecodeString(loginID); err != nil {
		return Operation{}, ErrDenied
	}
	return Operation{ID: "mcp-login:" + loginID, Kind: OAuthExchange, Subject: loginID}, nil
}

// ExchangeOAuthCode durably starts a browser attempt before running exchange.
// publish must atomically save the sealed credential and its receipt. Once a
// start commits, any error leaves the attempt closed to further exchanges.
func (c *Client) ExchangeOAuthCode(ctx context.Context, loginID string, exchange func() error, publish func(OAuthExchangeReceipt) error) error {
	if exchange == nil || publish == nil {
		return ErrDenied
	}
	op, err := oauthExchangeOperation(loginID)
	if err != nil {
		return err
	}
	grant, err := c.Begin(ctx, op)
	if err != nil {
		return err
	}
	if grant.Phase != Reserved {
		return ErrState
	}
	if err := c.Start(ctx, grant); err != nil {
		cleanup, cancel := context.WithTimeout(context.WithoutCancel(ctx), 5*time.Second)
		defer cancel()
		return errors.Join(err, c.Cancel(cleanup, grant))
	}
	if err := exchange(); err != nil {
		return ErrOAuthExchangeUnknown
	}
	if err := c.Authorize(ctx, grant); err != nil {
		return err
	}
	receipt := OAuthExchangeReceipt{Actor: c.actor, Operation: grant.ID, Epoch: grant.Epoch}
	if err := publish(receipt); err != nil {
		return err
	}
	return c.Finish(ctx, grant)
}

// RecoverOAuthExchange releases an attempt with a verified local commit
// receipt. loadCommitted must verify the sealed row and its receipt in local
// storage. An uncertain provider result alone cannot release the grant.
func (c *Client) RecoverOAuthExchange(ctx context.Context, loginID string, loadCommitted func() (OAuthExchangeReceipt, error)) error {
	if loadCommitted == nil {
		return ErrDenied
	}
	op, err := oauthExchangeOperation(loginID)
	if err != nil {
		return err
	}
	receipt, err := loadCommitted()
	if err != nil {
		return err
	}
	if receipt.Actor != c.actor || receipt.Operation != op.ID || receipt.Epoch <= 0 {
		return ErrState
	}
	grant, err := c.Status(ctx, op)
	if err != nil {
		return err
	}
	if grant.Epoch != receipt.Epoch || grant.Phase != Started && grant.Phase != Finished {
		return ErrState
	}
	return c.Finish(ctx, grant)
}
