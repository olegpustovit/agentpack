package network

import (
	"golang.org/x/sys/unix"
	"strconv"
)

func appProcessBirth(pid int) string {
	p, err := unix.SysctlKinfoProc("kern.proc.pid", pid)
	if err != nil || p.Proc.P_starttime.Sec == 0 {
		return ""
	}
	return strconv.FormatInt(p.Proc.P_starttime.Nano(), 10)
}
