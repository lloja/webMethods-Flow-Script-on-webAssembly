//! Message digests for `pub.security:generateHashValue`: MD2, MD5, SHA-1, SHA-224, SHA-256,
//! SHA-384, SHA-512, SHA-512/224, SHA-512/256 and SHA3-224/256/384/512, written out here to
//! avoid a dependency.

/// A digest algorithm that `generateHashValue` can compute here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Algorithm {
    Md2,
    Md5,
    Sha1,
    Sha224,
    Sha256,
    Sha384,
    Sha512,
    Sha512t224,
    Sha512t256,
    /// SHA-3 with this many output bits (224, 256, 384 or 512).
    Sha3(usize),
}

/// What a Java `MessageDigest.getInstance(name)` call gives for an algorithm name.
#[derive(Debug, PartialEq, Eq)]
pub enum Lookup {
    /// Computed here.
    Known(Algorithm),
    /// The server reports `status` "failure" for this name.
    Unknown,
}

/// Maps an algorithm name to its digest, matching the names Integration Server accepted
/// when probed (case-insensitive; `SHA`, `SHA1` and `SHA-2` are aliases).
pub fn lookup(name: &str) -> Lookup {
    let upper = name.to_ascii_uppercase();
    match upper.as_str() {
        "MD2" => Lookup::Known(Algorithm::Md2),
        "MD5" => Lookup::Known(Algorithm::Md5),
        "SHA" | "SHA1" | "SHA-1" => Lookup::Known(Algorithm::Sha1),
        "SHA224" | "SHA-224" => Lookup::Known(Algorithm::Sha224),
        "SHA2" | "SHA-2" | "SHA256" | "SHA-256" => Lookup::Known(Algorithm::Sha256),
        "SHA384" | "SHA-384" => Lookup::Known(Algorithm::Sha384),
        "SHA512" | "SHA-512" => Lookup::Known(Algorithm::Sha512),
        "SHA-512/224" | "SHA512/224" => Lookup::Known(Algorithm::Sha512t224),
        "SHA-512/256" | "SHA512/256" => Lookup::Known(Algorithm::Sha512t256),
        "SHA3-224" => Lookup::Known(Algorithm::Sha3(224)),
        "SHA3-256" => Lookup::Known(Algorithm::Sha3(256)),
        "SHA3-384" => Lookup::Known(Algorithm::Sha3(384)),
        "SHA3-512" => Lookup::Known(Algorithm::Sha3(512)),
        _ => Lookup::Unknown,
    }
}

/// The digest of `data` as lower-case hexadecimal text.
pub fn hex_digest(algorithm: Algorithm, data: &[u8]) -> String {
    digest(algorithm, data)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// The digest of `data` as bytes.
pub fn digest(algorithm: Algorithm, data: &[u8]) -> Vec<u8> {
    match algorithm {
        Algorithm::Md2 => md2(data).to_vec(),
        Algorithm::Md5 => md5(data).to_vec(),
        Algorithm::Sha1 => sha1(data).to_vec(),
        Algorithm::Sha224 => sha256_family(data, &SHA224_INIT)[..28].to_vec(),
        Algorithm::Sha256 => sha256_family(data, &SHA256_INIT).to_vec(),
        Algorithm::Sha384 => sha512_family(data, &SHA384_INIT)[..48].to_vec(),
        Algorithm::Sha512 => sha512_family(data, &SHA512_INIT).to_vec(),
        Algorithm::Sha512t224 => sha512_family(data, &sha512_t_init("SHA-512/224"))[..28].to_vec(),
        Algorithm::Sha512t256 => sha512_family(data, &sha512_t_init("SHA-512/256"))[..32].to_vec(),
        Algorithm::Sha3(bits) => sha3(data, bits / 8),
    }
}

/// Merkle-Damgard padding: `0x80`, zeros, then the bit length in `len_bytes` bytes.
fn pad(data: &[u8], block: usize, len_bytes: usize, big_endian: bool) -> Vec<u8> {
    let mut v = data.to_vec();
    v.push(0x80);
    while v.len() % block != block - len_bytes {
        v.push(0);
    }
    let bits = (data.len() as u128) * 8;
    let be = bits.to_be_bytes();
    let le = bits.to_le_bytes();
    if big_endian {
        v.extend_from_slice(&be[16 - len_bytes..]);
    } else {
        v.extend_from_slice(&le[..len_bytes]);
    }
    v
}

// ----- MD5 ------------------------------------------------------------------------------------

fn md5(data: &[u8]) -> [u8; 16] {
    const S: [u32; 64] = [
        7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20, 5,
        9, 14, 20, 5, 9, 14, 20, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 6, 10,
        15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
    ];
    let k: Vec<u32> = (0..64)
        .map(|i| ((i as f64 + 1.0).sin().abs() * 4294967296.0) as u32)
        .collect();
    let (mut a0, mut b0, mut c0, mut d0) =
        (0x67452301u32, 0xefcdab89u32, 0x98badcfeu32, 0x10325476u32);
    for chunk in pad(data, 64, 8, false).chunks(64) {
        let m: Vec<u32> = chunk
            .chunks(4)
            .map(|w| u32::from_le_bytes([w[0], w[1], w[2], w[3]]))
            .collect();
        let (mut a, mut b, mut c, mut d) = (a0, b0, c0, d0);
        for i in 0..64 {
            let (f, g) = match i / 16 {
                0 => ((b & c) | (!b & d), i),
                1 => ((d & b) | (!d & c), (5 * i + 1) % 16),
                2 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | !d), (7 * i) % 16),
            };
            let f = f.wrapping_add(a).wrapping_add(k[i]).wrapping_add(m[g]);
            a = d;
            d = c;
            c = b;
            b = b.wrapping_add(f.rotate_left(S[i]));
        }
        a0 = a0.wrapping_add(a);
        b0 = b0.wrapping_add(b);
        c0 = c0.wrapping_add(c);
        d0 = d0.wrapping_add(d);
    }
    let mut out = [0u8; 16];
    for (i, v) in [a0, b0, c0, d0].iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes());
    }
    out
}

// ----- SHA-1 ----------------------------------------------------------------------------------

fn sha1(data: &[u8]) -> [u8; 20] {
    let mut h: [u32; 5] = [0x67452301, 0xEFCDAB89, 0x98BADCFE, 0x10325476, 0xC3D2E1F0];
    for chunk in pad(data, 64, 8, true).chunks(64) {
        let mut w = [0u32; 80];
        for (i, word) in chunk.chunks(4).enumerate() {
            w[i] = u32::from_be_bytes([word[0], word[1], word[2], word[3]]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = h;
        for (i, wi) in w.iter().enumerate() {
            let (f, k) = match i / 20 {
                0 => ((b & c) | (!b & d), 0x5A827999),
                1 => (b ^ c ^ d, 0x6ED9EBA1),
                2 => ((b & c) | (b & d) | (c & d), 0x8F1BBCDC),
                _ => (b ^ c ^ d, 0xCA62C1D6u32),
            };
            let t = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(*wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = t;
        }
        for (x, y) in h.iter_mut().zip([a, b, c, d, e]) {
            *x = x.wrapping_add(y);
        }
    }
    let mut out = [0u8; 20];
    for (i, v) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&v.to_be_bytes());
    }
    out
}

// ----- SHA-224 / SHA-256 ----------------------------------------------------------------------

const SHA256_INIT: [u32; 8] = [
    0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
];
const SHA224_INIT: [u32; 8] = [
    0xc1059ed8, 0x367cd507, 0x3070dd17, 0xf70e5939, 0xffc00b31, 0x68581511, 0x64f98fa7, 0xbefa4fa4,
];

const K256: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

fn sha256_family(data: &[u8], init: &[u32; 8]) -> [u8; 32] {
    let mut h = *init;
    for chunk in pad(data, 64, 8, true).chunks(64) {
        let mut w = [0u32; 64];
        for (i, word) in chunk.chunks(4).enumerate() {
            w[i] = u32::from_be_bytes([word[0], word[1], word[2], word[3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let mut v = h;
        for i in 0..64 {
            let s1 = v[4].rotate_right(6) ^ v[4].rotate_right(11) ^ v[4].rotate_right(25);
            let ch = (v[4] & v[5]) ^ (!v[4] & v[6]);
            let t1 = v[7]
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K256[i])
                .wrapping_add(w[i]);
            let s0 = v[0].rotate_right(2) ^ v[0].rotate_right(13) ^ v[0].rotate_right(22);
            let maj = (v[0] & v[1]) ^ (v[0] & v[2]) ^ (v[1] & v[2]);
            let t2 = s0.wrapping_add(maj);
            v = [
                t1.wrapping_add(t2),
                v[0],
                v[1],
                v[2],
                v[3].wrapping_add(t1),
                v[4],
                v[5],
                v[6],
            ];
        }
        for (x, y) in h.iter_mut().zip(v) {
            *x = x.wrapping_add(y);
        }
    }
    let mut out = [0u8; 32];
    for (i, v) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&v.to_be_bytes());
    }
    out
}

// ----- SHA-384 / SHA-512 ----------------------------------------------------------------------

const SHA512_INIT: [u64; 8] = [
    0x6a09e667f3bcc908,
    0xbb67ae8584caa73b,
    0x3c6ef372fe94f82b,
    0xa54ff53a5f1d36f1,
    0x510e527fade682d1,
    0x9b05688c2b3e6c1f,
    0x1f83d9abfb41bd6b,
    0x5be0cd19137e2179,
];
const SHA384_INIT: [u64; 8] = [
    0xcbbb9d5dc1059ed8,
    0x629a292a367cd507,
    0x9159015a3070dd17,
    0x152fecd8f70e5939,
    0x67332667ffc00b31,
    0x8eb44a8768581511,
    0xdb0c2e0d64f98fa7,
    0x47b5481dbefa4fa4,
];

const K512: [u64; 80] = [
    0x428a2f98d728ae22,
    0x7137449123ef65cd,
    0xb5c0fbcfec4d3b2f,
    0xe9b5dba58189dbbc,
    0x3956c25bf348b538,
    0x59f111f1b605d019,
    0x923f82a4af194f9b,
    0xab1c5ed5da6d8118,
    0xd807aa98a3030242,
    0x12835b0145706fbe,
    0x243185be4ee4b28c,
    0x550c7dc3d5ffb4e2,
    0x72be5d74f27b896f,
    0x80deb1fe3b1696b1,
    0x9bdc06a725c71235,
    0xc19bf174cf692694,
    0xe49b69c19ef14ad2,
    0xefbe4786384f25e3,
    0x0fc19dc68b8cd5b5,
    0x240ca1cc77ac9c65,
    0x2de92c6f592b0275,
    0x4a7484aa6ea6e483,
    0x5cb0a9dcbd41fbd4,
    0x76f988da831153b5,
    0x983e5152ee66dfab,
    0xa831c66d2db43210,
    0xb00327c898fb213f,
    0xbf597fc7beef0ee4,
    0xc6e00bf33da88fc2,
    0xd5a79147930aa725,
    0x06ca6351e003826f,
    0x142929670a0e6e70,
    0x27b70a8546d22ffc,
    0x2e1b21385c26c926,
    0x4d2c6dfc5ac42aed,
    0x53380d139d95b3df,
    0x650a73548baf63de,
    0x766a0abb3c77b2a8,
    0x81c2c92e47edaee6,
    0x92722c851482353b,
    0xa2bfe8a14cf10364,
    0xa81a664bbc423001,
    0xc24b8b70d0f89791,
    0xc76c51a30654be30,
    0xd192e819d6ef5218,
    0xd69906245565a910,
    0xf40e35855771202a,
    0x106aa07032bbd1b8,
    0x19a4c116b8d2d0c8,
    0x1e376c085141ab53,
    0x2748774cdf8eeb99,
    0x34b0bcb5e19b48a8,
    0x391c0cb3c5c95a63,
    0x4ed8aa4ae3418acb,
    0x5b9cca4f7763e373,
    0x682e6ff3d6b2b8a3,
    0x748f82ee5defb2fc,
    0x78a5636f43172f60,
    0x84c87814a1f0ab72,
    0x8cc702081a6439ec,
    0x90befffa23631e28,
    0xa4506cebde82bde9,
    0xbef9a3f7b2c67915,
    0xc67178f2e372532b,
    0xca273eceea26619c,
    0xd186b8c721c0c207,
    0xeada7dd6cde0eb1e,
    0xf57d4f7fee6ed178,
    0x06f067aa72176fba,
    0x0a637dc5a2c898a6,
    0x113f9804bef90dae,
    0x1b710b35131c471b,
    0x28db77f523047d84,
    0x32caab7b40c72493,
    0x3c9ebe0a15c9bebc,
    0x431d67c49c100d4c,
    0x4cc5d4becb3e42b6,
    0x597f299cfc657e2a,
    0x5fcb6fab3ad6faec,
    0x6c44198c4a475817,
];

fn sha512_family(data: &[u8], init: &[u64; 8]) -> [u8; 64] {
    let mut h = *init;
    for chunk in pad(data, 128, 16, true).chunks(128) {
        let mut w = [0u64; 80];
        for (i, word) in chunk.chunks(8).enumerate() {
            w[i] = u64::from_be_bytes([
                word[0], word[1], word[2], word[3], word[4], word[5], word[6], word[7],
            ]);
        }
        for i in 16..80 {
            let s0 = w[i - 15].rotate_right(1) ^ w[i - 15].rotate_right(8) ^ (w[i - 15] >> 7);
            let s1 = w[i - 2].rotate_right(19) ^ w[i - 2].rotate_right(61) ^ (w[i - 2] >> 6);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let mut v = h;
        for i in 0..80 {
            let s1 = v[4].rotate_right(14) ^ v[4].rotate_right(18) ^ v[4].rotate_right(41);
            let ch = (v[4] & v[5]) ^ (!v[4] & v[6]);
            let t1 = v[7]
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K512[i])
                .wrapping_add(w[i]);
            let s0 = v[0].rotate_right(28) ^ v[0].rotate_right(34) ^ v[0].rotate_right(39);
            let maj = (v[0] & v[1]) ^ (v[0] & v[2]) ^ (v[1] & v[2]);
            let t2 = s0.wrapping_add(maj);
            v = [
                t1.wrapping_add(t2),
                v[0],
                v[1],
                v[2],
                v[3].wrapping_add(t1),
                v[4],
                v[5],
                v[6],
            ];
        }
        for (x, y) in h.iter_mut().zip(v) {
            *x = x.wrapping_add(y);
        }
    }
    let mut out = [0u8; 64];
    for (i, v) in h.iter().enumerate() {
        out[i * 8..i * 8 + 8].copy_from_slice(&v.to_be_bytes());
    }
    out
}

/// Initial hash value of SHA-512/t as FIPS 180-4 section 5.3.6 generates it: SHA-512 with the
/// IV XORed with `a5a5...a5` over the text `SHA-512/t`.
fn sha512_t_init(name: &str) -> [u64; 8] {
    let mut iv = SHA512_INIT;
    for v in iv.iter_mut() {
        *v ^= 0xa5a5_a5a5_a5a5_a5a5;
    }
    let digest = sha512_family(name.as_bytes(), &iv);
    let mut out = [0u64; 8];
    for (o, word) in out.iter_mut().zip(digest.chunks(8)) {
        *o = u64::from_be_bytes(word.try_into().unwrap());
    }
    out
}

// ----- SHA-3 (Keccak-f[1600]) -----------------------------------------------------------------

/// Round constant `ir`, from the LFSR of FIPS 202 section 3.2.5.
fn keccak_rc(ir: usize) -> u64 {
    let bit = |t: usize| -> u64 {
        let mut r: u16 = 1;
        for _ in 0..t % 255 {
            r <<= 1;
            if r & 0x100 != 0 {
                r ^= 0x171;
            }
        }
        (r & 1) as u64
    };
    (0..7).fold(0, |acc, j| acc | bit(j + 7 * ir) << ((1 << j) - 1))
}

fn keccak_f(a: &mut [u64; 25]) {
    // Rotation offsets (rho), walked along the path of FIPS 202 section 3.2.2.
    let mut rot = [0u32; 25];
    let (mut x, mut y) = (1usize, 0usize);
    for t in 0..24 {
        rot[x + 5 * y] = (((t + 1) * (t + 2) / 2) % 64) as u32;
        (x, y) = (y, (2 * x + 3 * y) % 5);
    }
    for ir in 0..24 {
        let c: [u64; 5] =
            std::array::from_fn(|x| a[x] ^ a[x + 5] ^ a[x + 10] ^ a[x + 15] ^ a[x + 20]);
        for x in 0..5 {
            let d = c[(x + 4) % 5] ^ c[(x + 1) % 5].rotate_left(1);
            for y in 0..5 {
                a[x + 5 * y] ^= d;
            }
        }
        let mut b = [0u64; 25];
        for x in 0..5 {
            for y in 0..5 {
                b[y + 5 * ((2 * x + 3 * y) % 5)] = a[x + 5 * y].rotate_left(rot[x + 5 * y]);
            }
        }
        for y in 0..5 {
            for x in 0..5 {
                a[x + 5 * y] = b[x + 5 * y] ^ (!b[(x + 1) % 5 + 5 * y] & b[(x + 2) % 5 + 5 * y]);
            }
        }
        a[0] ^= keccak_rc(ir);
    }
}

/// SHA-3 with an output of `out_len` bytes (28, 32, 48 or 64).
fn sha3(data: &[u8], out_len: usize) -> Vec<u8> {
    let rate = 200 - 2 * out_len;
    let mut m = data.to_vec();
    m.push(0x06);
    m.resize(m.len().div_ceil(rate) * rate, 0);
    let last = m.len() - 1;
    m[last] |= 0x80;
    let mut a = [0u64; 25];
    for block in m.chunks(rate) {
        for (lane, word) in a.iter_mut().zip(block.chunks(8)) {
            *lane ^= u64::from_le_bytes(word.try_into().unwrap());
        }
        keccak_f(&mut a);
    }
    a.iter()
        .flat_map(|lane| lane.to_le_bytes())
        .take(out_len)
        .collect()
}

// ----- MD2 ------------------------------------------------------------------------------------

/// The permutation of 0..255 built from the digits of pi (RFC 1319, appendix A.3).
const MD2_S: [u8; 256] = [
    41, 46, 67, 201, 162, 216, 124, 1, 61, 54, 84, 161, 236, 240, 6, 19, 98, 167, 5, 243, 192, 199,
    115, 140, 152, 147, 43, 217, 188, 76, 130, 202, 30, 155, 87, 60, 253, 212, 224, 22, 103, 66,
    111, 24, 138, 23, 229, 18, 190, 78, 196, 214, 218, 158, 222, 73, 160, 251, 245, 142, 187, 47,
    238, 122, 169, 104, 121, 145, 21, 178, 7, 63, 148, 194, 16, 137, 11, 34, 95, 33, 128, 127, 93,
    154, 90, 144, 50, 39, 53, 62, 204, 231, 191, 247, 151, 3, 255, 25, 48, 179, 72, 165, 181, 209,
    215, 94, 146, 42, 172, 86, 170, 198, 79, 184, 56, 210, 150, 164, 125, 182, 118, 252, 107, 226,
    156, 116, 4, 241, 69, 157, 112, 89, 100, 113, 135, 32, 134, 91, 207, 101, 230, 45, 168, 2, 27,
    96, 37, 173, 174, 176, 185, 246, 28, 70, 97, 105, 52, 64, 126, 15, 85, 71, 163, 35, 221, 81,
    175, 58, 195, 92, 249, 206, 186, 197, 234, 38, 44, 83, 13, 110, 133, 40, 132, 9, 211, 223, 205,
    244, 65, 129, 77, 82, 106, 220, 55, 200, 108, 193, 171, 250, 36, 225, 123, 8, 12, 189, 177, 74,
    120, 136, 149, 139, 227, 99, 232, 109, 233, 203, 213, 254, 59, 0, 29, 57, 242, 239, 183, 14,
    102, 88, 208, 228, 166, 119, 114, 248, 235, 117, 75, 10, 49, 68, 80, 180, 143, 237, 31, 26,
    219, 153, 141, 51, 159, 17, 131, 20,
];

fn md2(data: &[u8]) -> [u8; 16] {
    let pad = 16 - data.len() % 16;
    let mut m = data.to_vec();
    m.resize(data.len() + pad, pad as u8);
    // Checksum as in the RFC's reference code (the prose in section 3.2 omits the XOR).
    let mut checksum = [0u8; 16];
    let mut l = 0u8;
    for block in m.chunks(16) {
        for (c, b) in checksum.iter_mut().zip(block) {
            *c ^= MD2_S[(b ^ l) as usize];
            l = *c;
        }
    }
    m.extend_from_slice(&checksum);
    let mut x = [0u8; 48];
    for block in m.chunks(16) {
        for j in 0..16 {
            x[16 + j] = block[j];
            x[32 + j] = block[j] ^ x[j];
        }
        let mut t = 0usize;
        for round in 0..18 {
            for byte in x.iter_mut() {
                *byte ^= MD2_S[t];
                t = *byte as usize;
            }
            t = (t + round) & 0xff;
        }
    }
    let mut out = [0u8; 16];
    out.copy_from_slice(&x[..16]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    // Expected values are what Integration Server 11.1 returned for "abc" (2026-12-11).
    #[test]
    fn digests_of_abc_match_the_server() {
        let abc = b"abc";
        assert_eq!(
            hex_digest(Algorithm::Md5, abc),
            "900150983cd24fb0d6963f7d28e17f72"
        );
        assert_eq!(
            hex_digest(Algorithm::Sha1, abc),
            "a9993e364706816aba3e25717850c26c9cd0d89d"
        );
        assert_eq!(
            hex_digest(Algorithm::Sha224, abc),
            "23097d223405d8228642a477bda255b32aadbce4bda0b3f7e36c9da7"
        );
        assert_eq!(
            hex_digest(Algorithm::Sha256, abc),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            hex_digest(Algorithm::Sha384, abc),
            "cb00753f45a35e8bb5a03d699ac65007272c32ab0eded1631a8b605a43ff5bed8086072ba1e7cc2358baeca134c825a7"
        );
        assert_eq!(
            hex_digest(Algorithm::Sha512, abc),
            "ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f"
        );
    }

    #[test]
    fn multi_block_and_boundary_lengths() {
        // Known vectors: empty input and the 56-byte NIST message (forces a second block).
        assert_eq!(
            hex_digest(Algorithm::Md5, b""),
            "d41d8cd98f00b204e9800998ecf8427e"
        );
        assert_eq!(
            hex_digest(
                Algorithm::Sha256,
                b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"
            ),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
        assert_eq!(
            hex_digest(
                Algorithm::Sha1,
                b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"
            ),
            "84983e441c3bd26ebaae4aa1f95129e5e54670f1"
        );
        // UTF-8 bytes of "é€", checked against the server's MD5.
        assert_eq!(
            hex_digest(Algorithm::Md5, "é€".as_bytes()),
            "d75285edbed0b771f00bbaefc623c709"
        );
        let long = vec![b'a'; 1000];
        assert_eq!(hex_digest(Algorithm::Sha512, &long).len(), 128);
    }

    // Vectors from RFC 1319 (MD2) and FIPS 180-4 / FIPS 202 examples ("abc" and the empty string).
    #[test]
    fn md2_sha512_t_and_sha3_vectors() {
        let d = |a, s: &str| hex_digest(a, s.as_bytes());
        assert_eq!(d(Algorithm::Md2, ""), "8350e5a3e24c153df2275c9f80692773");
        assert_eq!(d(Algorithm::Md2, "a"), "32ec01ec4a6dac72c0ab96fb34c0b5d1");
        assert_eq!(d(Algorithm::Md2, "abc"), "da853b0d3f88d99b30283a69e6ded6bb");
        assert_eq!(
            d(Algorithm::Md2, "message digest"),
            "ab4f496bfb2a530b219ff33031fe06b0"
        );
        assert_eq!(
            d(
                Algorithm::Md2,
                "12345678901234567890123456789012345678901234567890123456789012345678901234567890"
            ),
            "d5976f79d83d3a0dc9806c3c66f3efd8"
        );
        assert_eq!(
            d(Algorithm::Sha512t224, "abc"),
            "4634270f707b6a54daae7530460842e20e37ed265ceee9a43e8924aa"
        );
        assert_eq!(
            d(Algorithm::Sha512t256, "abc"),
            "53048e2681941ef99b2e29b76b4c7dabe4c2d0c634fc6d46e0e2f13107e7af23"
        );
        assert_eq!(
            d(Algorithm::Sha3(224), "abc"),
            "e642824c3f8cf24ad09234ee7d3c766fc9a3a5168d0c94ad73b46fdf"
        );
        assert_eq!(
            d(Algorithm::Sha3(256), ""),
            "a7ffc6f8bf1ed76651c14756a061d662f580ff4de43b49fa82d80a4b80f8434a"
        );
        assert_eq!(
            d(Algorithm::Sha3(256), "abc"),
            "3a985da74fe225b2045c172d6bd390bd855f086e3e9d525b46bfe24511431532"
        );
        assert_eq!(
            d(Algorithm::Sha3(384), "abc"),
            "ec01498288516fc926459f58e2c6ad8df9b473cb0fc08c2596da7cf0e49be4b298d88cea927ac7f539f1edf228376d25"
        );
        assert_eq!(
            d(Algorithm::Sha3(512), "abc"),
            "b751850b1a57168a5693cd924b6b096e08f621827444f70d884f5d0240d2712e10e116e9192af3c91a7ec57647e3934057340b4cf408d5a56592f8274eec53f0"
        );
        // An exact multiple of the SHA3-256 rate (136 bytes) takes a whole extra padding block.
        assert_eq!(hex_digest(Algorithm::Sha3(256), &[b'a'; 136]).len(), 64);
    }

    #[test]
    fn algorithm_names() {
        assert_eq!(lookup("sha-256"), Lookup::Known(Algorithm::Sha256));
        assert_eq!(lookup("SHA-2"), Lookup::Known(Algorithm::Sha256));
        assert_eq!(lookup("SHA"), Lookup::Known(Algorithm::Sha1));
        assert_eq!(lookup("sha3-256"), Lookup::Known(Algorithm::Sha3(256)));
        assert_eq!(lookup("SHA3-999"), Lookup::Unknown);
        assert_eq!(lookup("MD-5"), Lookup::Unknown);
        assert_eq!(lookup(" SHA-256"), Lookup::Unknown);
    }
}
