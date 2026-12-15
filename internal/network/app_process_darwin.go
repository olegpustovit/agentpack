package network

import (
	"strconv"

	"golang.org/x/sys/unix"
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
