//go:build !linux && !darwin

package network

import (
	"os"
	"time"
)

// On Windows, closing the worker's Job Object kills the tree even if the worker crashes.
func rememberAppProcess(string, *os.Process) (appProcess, error) { return appProcess{}, nil }
func RecoverAppProcess(string) error                             { return nil }

func stopAppProcess(term *terminal, process *os.Process, done <-chan struct{}, _ appProcess) error {
	select {
	case <-done:
		return nil
	default:
	}
	_ = term.terminate(process, false, false)
	timer := time.NewTimer(appStopGrace)
	defer timer.Stop()
	select {
	case <-done:
		return nil
	case <-timer.C:
	}
	_ = term.terminate(process, true, false)
	<-done
	return nil
}
