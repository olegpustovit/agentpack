//go:build !linux && !darwin

package network

import "os"

// On Windows, closing the worker's Job Object kills the tree even if the worker crashes.
func rememberAppProcess(string, *os.Process) error { return nil }
func RecoverAppProcess(string) error               { return nil }
