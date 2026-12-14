//go:build linux || darwin

package native

import (
	"errors"
	"os"

	"golang.org/x/sys/unix"
)

func openMeshSecretKey(directory string) (*os.File, error) {
	dir, err := unix.Open(directory, unix.O_RDONLY|unix.O_DIRECTORY|unix.O_NOFOLLOW|unix.O_CLOEXEC, 0)
	if err != nil {
		return nil, err
	}
	defer unix.Close(dir)
	if err := checkMeshKeyMode(dir, unix.S_IFDIR, 0700); err != nil {
		return nil, err
	}
	// Nonblocking open lets the descriptor check reject a FIFO without waiting.
	fd, err := unix.Openat(dir, meshKeyFilename, unix.O_RDONLY|unix.O_NOFOLLOW|unix.O_NONBLOCK|unix.O_CLOEXEC, 0)
	if err != nil {
		return nil, err
	}
	if err := checkMeshKeyMode(fd, unix.S_IFREG, 0600); err != nil {
		unix.Close(fd)
		return nil, err
	}
	return os.NewFile(uintptr(fd), meshKeyFilename), nil
}

func checkMeshKeyMode(fd int, fileType, mode uint32) error {
	var stat unix.Stat_t
	if err := unix.Fstat(fd, &stat); err != nil {
		return err
	}
	if int(stat.Uid) != os.Geteuid() || uint32(stat.Mode) != fileType|mode {
		return errors.New("mesh key and its directory must be owner-only regular file and directory with modes 0600 and 0700")
	}
	return checkMeshKeyACL(fd)
}
