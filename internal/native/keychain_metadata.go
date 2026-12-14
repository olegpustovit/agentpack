package native

import (
	"regexp"
	"time"
)

var keychainModifiedPattern = regexp.MustCompile(`"mdat"<timedate>=0x[0-9A-F]+\s+"(\d{14})Z`)

// KeychainModified reads only the modification timestamp from Keychain attributes.
// A zero-value codec or an installed library without the metadata capability uses Go.
func (c SecretCodec) KeychainModified(attrs []byte) (time.Time, bool) {
	var stamp []byte
	if c.keychainModified != nil {
		var valid bool
		stamp, valid = c.keychainModified(attrs)
		if !valid {
			return time.Time{}, false
		}
	} else if match := keychainModifiedPattern.FindSubmatch(attrs); match != nil {
		stamp = match[1]
	}
	if len(stamp) == 0 {
		return time.Time{}, false
	}
	modified, err := time.Parse("20060102150405", string(stamp))
	return modified, err == nil
}
