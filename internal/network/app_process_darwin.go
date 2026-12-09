package network

import (
	"golang.org/x/sys/unix"
	"os/exec"
	"strconv"
)

func appProcessBirth(pid int) string {
	p, err := unix.SysctlKinfoProc("kern.proc.pid", pid)
	if err != nil || p.Proc.P_starttime.Sec == 0 {
		return ""
	}
	return strconv.FormatInt(p.Proc.P_starttime.Nano(), 10)
}

func appRebootedSince(birth string) bool {
	boot, err := unix.SysctlTimeval("kern.boottime")
	started, parseErr := strconv.ParseInt(birth, 10, 64)
	return err == nil && parseErr == nil && started < boot.Nano()
}

func waitAppProcess(term *terminal, cmd *exec.Cmd) {
	// Observe exit without reaping the leader, so its group ID cannot be reused.
	if fd, err := unix.Kqueue(); err == nil {
		defer unix.Close(fd)
		watch := unix.Kevent_t{Ident: uint64(cmd.Process.Pid), Filter: unix.EVFILT_PROC, Flags: unix.EV_ADD | unix.EV_ONESHOT, Fflags: unix.NOTE_EXIT}
		var result [1]unix.Kevent_t
		_, err = unix.Kevent(fd, []unix.Kevent_t{watch}, nil, nil)
		if err == nil {
			for {
				_, err = unix.Kevent(fd, nil, result[:], nil)
				if err != unix.EINTR {
					break
				}
			}
		}
		if err == nil || err == unix.ESRCH {
			_ = term.terminate(cmd.Process, true, false)
		}
	}
	_ = term.wait(cmd)
}
