// XChaCha20-Poly1305 (draft-irtf-cfrg-xchacha-03 and RFC 8439), with empty AAD.
use std::hint::black_box;

pub(crate) const KEY_LEN: usize = 32;
pub(crate) const NONCE_LEN: usize = 24;
pub(crate) const TAG_LEN: usize = 16;
pub(crate) const MAX_MESSAGE: u64 = u32::MAX as u64 * 64;

pub(crate) struct Aead {
    subkey: [u32; 8],
    nonce: [u32; 3],
}

impl Aead {
    pub(crate) fn new(key: &[u8; KEY_LEN], nonce: &[u8; NONCE_LEN]) -> Self {
        let key = words(key);
        let state = rounds(initial(key, words(&nonce[..16])));
        let subkey = [
            state[0], state[1], state[2], state[3], state[12], state[13], state[14], state[15],
        ];
        let [lo, hi] = words(&nonce[16..]);
        Self {
            subkey,
            nonce: [0, lo, hi],
        }
    }

    pub(crate) fn crypt(&self, input: &[u8], output: &mut [u8]) {
        for (index, (src, dst)) in input.chunks(64).zip(output.chunks_mut(64)).enumerate() {
            for ((dst, &src), key) in dst.iter_mut().zip(src).zip(self.block(index as u32 + 1)) {
                *dst = src ^ key;
            }
        }
    }

    pub(crate) fn tag(&self, ciphertext: &[u8]) -> [u8; TAG_LEN] {
        let key = self.block(0);
        let r = le128(&key[..16]) & 0x0fff_fffc_0fff_fffc_0fff_fffc_0fff_ffff;
        let mut poly = Poly1305 {
            r: limbs(r),
            h: [0; 3],
        };
        for chunk in ciphertext.chunks(16) {
            let mut padded = [0; 16];
            padded[..chunk.len()].copy_from_slice(chunk);
            poly.block(u128::from_le_bytes(padded));
        }
        // The first eight bytes encode the empty AAD length.
        poly.block((ciphertext.len() as u128) << 64);
        poly.finish()
            .wrapping_add(le128(&key[16..32]))
            .to_le_bytes()
    }

    pub(crate) fn verifies(&self, ciphertext: &[u8], tag: &[u8; TAG_LEN]) -> bool {
        let difference = u128::from_le_bytes(self.tag(ciphertext)) ^ u128::from_le_bytes(*tag);
        black_box(difference) == 0
    }

    fn block(&self, counter: u32) -> [u8; 64] {
        let [n0, n1, n2] = self.nonce;
        let state = initial(self.subkey, [counter, n0, n1, n2]);
        let mut bytes = [0; 64];
        for ((word, original), out) in rounds(state)
            .into_iter()
            .zip(state)
            .zip(bytes.as_chunks_mut::<4>().0)
        {
            *out = word.wrapping_add(original).to_le_bytes();
        }
        bytes
    }
}

fn words<const N: usize>(bytes: &[u8]) -> [u32; N] {
    std::array::from_fn(|i| u32::from_le_bytes(bytes[i * 4..][..4].try_into().unwrap()))
}

fn initial(key: [u32; 8], tail: [u32; 4]) -> [u32; 16] {
    let mut state = [0; 16];
    state[..4].copy_from_slice(&words::<4>(b"expand 32-byte k"));
    state[4..12].copy_from_slice(&key);
    state[12..].copy_from_slice(&tail);
    state
}

fn rounds(mut x: [u32; 16]) -> [u32; 16] {
    for _ in 0..10 {
        for (a, b, c, d) in [
            (0, 4, 8, 12),
            (1, 5, 9, 13),
            (2, 6, 10, 14),
            (3, 7, 11, 15),
            (0, 5, 10, 15),
            (1, 6, 11, 12),
            (2, 7, 8, 13),
            (3, 4, 9, 14),
        ] {
            x[a] = x[a].wrapping_add(x[b]);
            x[d] = (x[d] ^ x[a]).rotate_left(16);
            x[c] = x[c].wrapping_add(x[d]);
            x[b] = (x[b] ^ x[c]).rotate_left(12);
            x[a] = x[a].wrapping_add(x[b]);
            x[d] = (x[d] ^ x[a]).rotate_left(8);
            x[c] = x[c].wrapping_add(x[d]);
            x[b] = (x[b] ^ x[c]).rotate_left(7);
        }
    }
    x
}

const MASK44: u128 = (1 << 44) - 1;
const MASK42: u128 = (1 << 42) - 1;

fn le128(bytes: &[u8]) -> u128 {
    u128::from_le_bytes(bytes.try_into().unwrap())
}

fn limbs(x: u128) -> [u128; 3] {
    [x & MASK44, (x >> 44) & MASK44, x >> 88]
}

struct Poly1305 {
    r: [u128; 3],
    h: [u128; 3],
}

impl Poly1305 {
    fn block(&mut self, data: u128) {
        let [m0, m1, m2] = limbs(data);
        let [r0, r1, r2] = self.r;
        let [h0, h1, h2] = self.h;
        let (h0, h1, h2) = (h0 + m0, h1 + m1, h2 + m2 + (1 << 40));
        // Products above the third limb wrap since 2^132 is 20 modulo 2^130-5.
        let d0 = h0 * r0 + h1 * r2 * 20 + h2 * r1 * 20;
        let d1 = h0 * r1 + h1 * r0 + h2 * r2 * 20 + (d0 >> 44);
        let d2 = h0 * r2 + h1 * r1 + h2 * r0 + (d1 >> 44);
        let h0 = (d0 & MASK44) + (d2 >> 42) * 5;
        self.h = [h0 & MASK44, (d1 & MASK44) + (h0 >> 44), d2 & MASK42];
    }

    fn finish(self) -> u128 {
        let [h0, h1, h2] = self.h;
        let h2 = h2 + (h1 >> 44);
        let h0 = h0 + (h2 >> 42) * 5;
        let h1 = (h1 & MASK44) + (h0 >> 44);
        let h2 = h2 & MASK42;
        let h0 = h0 & MASK44;
        // Adding five carries out of bit 129 exactly when h is at least the modulus.
        let g0 = h0 + 5;
        let g1 = h1 + (g0 >> 44);
        let g2 = h2 + (g1 >> 44);
        let subtract = g2 >> 42;
        (h0 | (h1 << 44) | (h2 << 88)).wrapping_add(5 * subtract)
    }
}
