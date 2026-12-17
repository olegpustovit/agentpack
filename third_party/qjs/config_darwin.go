package qjs

import (
	"os"
	"syscall"
	"unsafe"

	"golang.org/x/sys/unix"
)

func needsInterpreter() bool {
	// Hardened Runtime kills a process that executes unsigned JIT pages.
	const csOpsStatus, csRuntime = 0, 0x10000
	var flags uint32
	_, _, errno := syscall.Syscall6(unix.SYS_CSOPS, uintptr(os.Getpid()), csOpsStatus,
		uintptr(unsafe.Pointer(&flags)), unsafe.Sizeof(flags), 0, 0)
	return errno != 0 || flags&csRuntime != 0
}
