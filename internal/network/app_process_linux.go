package network

import (
	"os"
	"path/filepath"
	"strconv"
	"strings"
)

func appProcessBirth(pid int) string {
	data, err := os.ReadFile(filepath.Join("/proc", strconv.Itoa(pid), "stat"))
	if err != nil {
		return ""
	}
	rest := strings.Fields(string(data[strings.LastIndexByte(string(data), ')')+1:]))
	if len(rest) < 20 {
		return ""
	}
	boot, err := os.ReadFile("/proc/sys/kernel/random/boot_id")
	if err != nil {
		return ""
	}
	return strings.TrimSpace(string(boot)) + ":" + rest[19]
}

func appRebootedSince(birth string) bool {
	boot, err := os.ReadFile("/proc/sys/kernel/random/boot_id")
	return err == nil && !strings.HasPrefix(birth, strings.TrimSpace(string(boot))+":")
}
