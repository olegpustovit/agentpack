//go:build linux || darwin

package network

import (
	"encoding/json"
	"errors"
	"os"
	"syscall"

	"github.com/olegpustovit/agentpack/internal/paths"
)

type appProcess struct {
	PID   int
	Birth string
}

func rememberAppProcess(file string, process *os.Process) error {
	birth := appProcessBirth(process.Pid)
	if birth == "" {
		return errors.New("cannot verify app process identity")
	}
	data, _ := json.Marshal(appProcess{PID: process.Pid, Birth: birth})
	return paths.WriteAtomic(file, data, 0600)
}

// RecoverAppProcess stops a recorded app process group that is still ours; a group that ended, or whose ID
// now belongs to someone else (a reused PID, a reboot), needs nothing.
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
	if err := syscall.Kill(-process.PID, 0); errors.Is(err, syscall.ESRCH) {
		return nil
	}
	if appRebootedSince(process.Birth) {
		return nil
	}
	// No birth: the leader exited while its group lives on. A PID is never reused while it names a group,
	// so that group is still ours. Another birth: the PID was reused after the group ended.
	if birth := appProcessBirth(process.PID); birth != "" && birth != process.Birth {
		return nil
	}
	if err := syscall.Kill(-process.PID, syscall.SIGKILL); err != nil && !errors.Is(err, syscall.ESRCH) {
		return err
	}
	return nil
}
