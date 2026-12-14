#ifndef AP_ABI_H
#define AP_ABI_H
#include <stddef.h>
#include <stdint.h>

typedef struct { uint8_t *ptr; size_t len; } ap_buf;
typedef struct {
    uint32_t size;
    uint16_t abi_major, abi_minor;
    uint64_t caps;
} ap_abi_info;

/* Every libap_* cdylib exports, with its prefix:
   int  ap_<name>_abi(ap_abi_info *out);
   int  ap_<name>_open(void **out);
   int  ap_<name>_call(void *h, uint32_t op, const ap_buf *in, size_t nin, ap_buf *out, size_t nout);
   void ap_<name>_free(ap_buf buf);
   void ap_<name>_close(void *h);
   uint64_t ap_<name>_alloc_count(void);
   abi_major is 1. Return 0 ok, 1 unsupported, 2 failed.
   pm ops: 1 digest (in[0] directory path, out[0] digest bytes),
           2 lock_check (in[0] pack.lock bytes),
           3 cache_verify (in[0] directory, in[1] expected digest; 3 mismatch),
           4 stage_files (in[0] directory, out[0] NUL-terminated relative paths),
           5 archive_link (in[0] clean relative parent, in[1] target; 3 reject),
           6 resolve_wave (in[0] NUL-terminated pending module IDs, out[0] unique IDs).
   secrets ops (libap_secrets_ prefix):
           1 seal (plaintext, key, nonce), 2 open (sealed, key),
           3 record put (plaintext, key, nonce, aad),
           4 record get (sealed, key, aad). Capability bit 0 advertises 3/4.
           Key: 32 bytes. Nonce: 24 random bytes, unique per key.
           Sealed: nonce || ciphertext || tag. Record AAD must be nonempty.
   out buffers belong to the lib until ap_<name>_free.
*/
#endif
