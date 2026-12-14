package native

import (
	"errors"
	"runtime"

	"github.com/ebitengine/purego"
	"golang.org/x/sys/unix"
)

func checkMeshKeyACL(fd int) error {
	var getACL func(int32) uintptr
	var freeACL func(uintptr) int32
	var getErrno func() *int32
	purego.RegisterLibFunc(&getACL, purego.RTLD_DEFAULT, "acl_get_fd")
	purego.RegisterLibFunc(&freeACL, purego.RTLD_DEFAULT, "acl_free")
	purego.RegisterLibFunc(&getErrno, purego.RTLD_DEFAULT, "__error")

	// Darwin ACLs can grant access beyond the Unix mode bits.
	runtime.LockOSThread()
	errno := getErrno()
	*errno = 0
	acl := getACL(int32(fd))
	result := unix.Errno(*errno)
	runtime.UnlockOSThread()
	if acl != 0 {
		freeACL(acl)
		return errors.New("mesh key and its directory cannot have extended ACLs")
	}
	if result != unix.ENOENT {
		return errors.New("could not verify the mesh key ACL")
	}
	return nil
}
