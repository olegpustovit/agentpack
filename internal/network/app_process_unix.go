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

// RecoverAppProcess stops an orphan only while the recorded group leader still has its original identity.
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
	if appProcessBirth(process.PID) != process.Birth {
		return errors.New("cannot verify the app process group")
	}
	if err := syscall.Kill(-process.PID, syscall.SIGKILL); err != nil && !errors.Is(err, syscall.ESRCH) {
		return err
	}
	return nil
}
