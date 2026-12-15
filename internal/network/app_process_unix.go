//go:build linux || darwin

package network

import (
	"encoding/json"
	"errors"
	"os"
	"syscall"
	"time"

	"github.com/olegpustovit/agentpack/internal/paths"
)

func rememberAppProcess(file string, child *os.Process) (appProcess, error) {
	process := appProcess{PID: child.Pid, Birth: appProcessBirth(child.Pid)}
	if process.Birth == "" {
		return process, errors.New("cannot verify app process identity")
	}
	data, _ := json.Marshal(process)
	return process, paths.WriteAtomic(file, data, 0600)
}

// RecoverAppProcess stops a recorded app process group that is still ours.
func RecoverAppProcess(file string) error {
	data, err := os.ReadFile(file)
	if os.IsNotExist(err) {
		return nil
	}
	if err != nil {
		return err
	}
	var process appProcess
	if json.Unmarshal(data, &process) != nil || process.PID < 2 || process.Birth == "" {
		return errors.New("invalid app process identity")
	}
	if appRebootedSince(process.Birth) {
		return nil
	}
	return process.stop()
}

func (process appProcess) stop() error {
	if err := process.signal(syscall.SIGTERM); err != nil {
		if errors.Is(err, syscall.ESRCH) {
			return nil
		}
		return err
	}
	err := process.wait(appStopGrace)
	if !errors.Is(err, errAppGroupRunning) {
		return err
	}
	if err := process.signal(syscall.SIGKILL); err != nil {
		if errors.Is(err, syscall.ESRCH) {
			return nil
		}
		return err
	}
	return process.wait(time.Second)
}

func (process appProcess) signal(signal syscall.Signal) error {
	if err := syscall.Kill(-process.PID, 0); err != nil && !errors.Is(err, syscall.EPERM) {
		return err
	}
	// No birth: the leader exited while its group lives on. A PID is never reused while it names a group,
	// so that group is still ours. Another birth: the PID was reused after the group ended.
	if birth := appProcessBirth(process.PID); birth != "" && birth != process.Birth {
		return syscall.ESRCH
	}
	if signal == 0 {
		return nil
	}
	return syscall.Kill(-process.PID, signal)
}

var errAppGroupRunning = errors.New("app process group is still running")

func (process appProcess) wait(timeout time.Duration) error {
	timer := time.NewTimer(timeout)
	defer timer.Stop()
	tick := time.NewTicker(10 * time.Millisecond)
	defer tick.Stop()
	for {
		err := process.signal(0)
		if errors.Is(err, syscall.ESRCH) {
			return nil
		}
		if err != nil {
			return err
		}
		select {
		case <-timer.C:
			return errAppGroupRunning
		case <-tick.C:
		}
	}
}

func stopAppProcess(_ *terminal, _ *os.Process, done <-chan struct{}, process appProcess) error {
	if process.Birth != "" {
		if err := process.stop(); err != nil {
			return err
		}
	}
	<-done
	return nil
}
