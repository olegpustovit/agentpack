//go:build !darwin

package qjs

func needsInterpreter() bool { return false }
