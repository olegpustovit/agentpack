package native

import "time"

// KeychainModified reads only the modification timestamp from Keychain attributes.
func (c SecretCodec) KeychainModified(attrs []byte) (time.Time, bool) {
	if c.keychainModified == nil {
		return time.Time{}, false
	}
	stamp, valid := c.keychainModified(attrs)
	if !valid {
		return time.Time{}, false
	}
	modified, err := time.Parse("20060102150405", string(stamp))
	return modified, err == nil
}
