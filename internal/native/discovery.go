package native

import (
	"os"
	"path/filepath"
	"runtime"
)

// FindInstalledLibrary tries the local pin first, then libraries next to the
// executable and in its parent release directory. try opens the candidate,
// checks its ABI, and returns true when the caller can retain it. Development
// overrides belong to the caller and take precedence over installed discovery.
func FindInstalledLibrary(name string, abiMajor uint16, try func(string) bool) bool {
	return discoverLibrary(name, abiMajor, try, func(error) {})
}

func discoverLibrary(name string, abiMajor uint16, try func(string) bool, report func(error)) bool {
	if (runtime.GOOS != "linux" && runtime.GOOS != "darwin" && runtime.GOOS != "windows") ||
		(runtime.GOARCH != "amd64" && runtime.GOARCH != "arm64") {
		return false
	}
	if path, err := pinnedLibraryPath(name, abiMajor); err != nil {
		report(err)
	} else if path != "" && try(path) {
		return true
	}
	exe, err := os.Executable()
	return err == nil && findInstalledLibrary(exe, name, abiMajor, try, report)
}

func findInstalledLibrary(exe, name string, abiMajor uint16, try func(string) bool, report func(error)) bool {
	if resolved, err := filepath.EvalSymlinks(exe); err == nil {
		exe = resolved
	}
	filenames := []string{releaseLibraryFilename(name)}
	if runtime.GOOS == "windows" {
		filenames = append(filenames, CargoLibraryFilename(name))
	}
	adjacent := filepath.Dir(exe)
	if runtime.GOOS == "darwin" && filepath.Base(adjacent) == "MacOS" {
		contents := filepath.Dir(adjacent)
		if filepath.Base(contents) == "Contents" && filepath.Ext(filepath.Dir(contents)) == ".app" {
			manifest := filepath.Join(contents, "Resources", "release-manifest.json")
			path := filepath.Join(contents, "Frameworks", filenames[0])
			if info, err := os.Stat(path); err == nil && info.Mode().IsRegular() {
				if err := verifyBundledLibrary(manifest, path, name, abiMajor); err != nil {
					report(err)
				} else if try(path) {
					return true
				}
			}
		}
	}

	for _, root := range []string{adjacent, filepath.Dir(adjacent)} {
		dir := filepath.Join(root, "agentpack-libs", name)
		manifest := filepath.Join(root, "release-manifest.json")
		versions, err := os.ReadDir(dir)
		if err != nil {
			continue
		}
		for _, version := range versions {
			for _, filename := range filenames {
				path := filepath.Join(dir, version.Name(), filename)
				info, err := os.Stat(path)
				if err != nil || !info.Mode().IsRegular() {
					continue
				}
				if err := verifyLibraryManifest(manifest, path, name, version.Name(), abiMajor); err != nil {
					report(err)
				} else if try(path) {
					return true
				}
			}
		}
	}
	return false
}

func verifyBundledLibrary(manifest, path, name string, abiMajor uint16) error {
	data, err := os.ReadFile(manifest)
	if err != nil {
		return err
	}
	pin, err := decodeReleaseManifest(data)
	if err != nil {
		return err
	}
	_, digest, err := libraryRelease(pin, name, abiMajor)
	if err != nil {
		return err
	}
	return verifyLibraryHash(path, digest[:])
}

// CargoLibraryFilename returns the platform name emitted for a cdylib.
func CargoLibraryFilename(name string) string {
	if runtime.GOOS == "windows" {
		return "ap_" + name + ".dll"
	}
	return releaseLibraryFilename(name)
}
