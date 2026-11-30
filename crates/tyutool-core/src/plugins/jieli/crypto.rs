//! JieLi cryptographic algorithms & checksums.
//!
//! Implements:
//! 1. CRC8-Maxim (polynomial 0x31 / reversed 0x8C) used in serial bootloader sync.
//! 2. JieLi ENC / SFC stream cipher used for flash payload and filesystem metadata.

/// Calculate 8-bit CRC-Maxim (poly 0x31 / reversed 0x8C, init 0x00).
pub fn crc8_maxim(data: &[u8]) -> u8 {
    let mut crc = 0u8;
    for &b in data {
        crc ^= b;
        for _ in 0..8 {
            if (crc & 1) != 0 {
                crc = (crc >> 1) ^ 0x8C;
            } else {
                crc >>= 1;
            }
        }
    }
    crc
}

/// Calculate CRC16-CCITT with custom initial CRC.
pub fn crc16_ccitt_init(data: &[u8], init_crc: u16) -> u16 {
    let mut crc = init_crc;
    for &byte in data {
        crc ^= (byte as u16) << 8;
        for _ in 0..8 {
            if (crc & 0x8000) != 0 {
                crc = (crc << 1) ^ 0x1021;
            } else {
                crc <<= 1;
            }
        }
    }
    crc
}

const MENGLI_MAGIC: &[u8] = &[
    195, 207, 192, 232, 206, 210, 176, 174, 196, 227, 163, 172, 211, 241, 193, 214,
];

/// JieLi MengLi CrcDecode cipher for RAM loader upload.
pub fn jl_crc_cipher(buff: &mut [u8], key: u32) {
    let k_hi = ((key >> 16) & 0xFFFF) as u16;
    let k_lo = (key & 0xFFFF) as u16;
    let mut crc = crc16_ccitt_init(&k_hi.to_le_bytes(), k_lo);
    let mlen = MENGLI_MAGIC.len();
    for (i, b) in buff.iter_mut().enumerate() {
        let mi = i % mlen;
        crc = crc16_ccitt_init(&MENGLI_MAGIC[mi..mi + 1], crc);
        *b ^= (crc & 0xFF) as u8;
    }
}

/// JieLi ENC stream cipher.
pub fn jl_enc_cipher(buff: &mut [u8], key: u16) -> u16 {
    let mut k = key;
    for b in buff.iter_mut() {
        *b ^= (k & 0xFF) as u8;
        k = (k << 1) ^ if (k & 0x8000) != 0 { 0x1021 } else { 0 };
    }
    k
}

/// JieLi SFC block cipher (involutory XOR cipher).
pub fn jl_sfc_cipher(buff: &mut [u8], base: usize, key: u16, blocksize: usize) {
    if blocksize == 0 {
        return;
    }
    let mut i = 0;
    while i < buff.len() {
        let chunk_len = (buff.len() - i).min(blocksize);
        let chunk_key = key ^ (((i.wrapping_sub(base)) >> 2) as u16);
        jl_enc_cipher(&mut buff[i..i + chunk_len], chunk_key);
        i += blocksize;
    }
}

/// JieLi CD03 16-bit LFSR stream cipher (`jl_crypto::cd03_crc_encode`).
///
/// Symmetric XOR cipher; running twice with the same `key` and `offset` restores the input.
pub fn cd03_cipher(buff: &mut [u8], key: u16, offset: usize) {
    if buff.is_empty() {
        return;
    }

    let mut bx = key;
    if offset != 0 {
        bx ^= (offset >> 2) as u16;
    }

    buff[0] ^= (bx & 0xFF) as u8;

    for byte in buff.iter_mut().skip(1) {
        let ah = ((bx >> 8) & 0xFF) as u8;
        let al = (bx & 0xFF) as u8;

        let dl = (ah >> 7) ^ 0x10;
        let mut cl = ((dl & 1) << 3) ^ ah;
        cl = (cl << 1) | (al >> 7);

        let mut new_al = ((dl & 1) << 4) ^ al;
        new_al = (new_al << 1) | (dl & 1);

        *byte ^= new_al;
        bx = ((cl as u16) << 8) | (new_al as u16);
    }
}

/// Encrypt or decrypt a 16-byte JieLi RAM-loader SCSI CDB (`0x8ea120`).
///
/// Sets `cdb[11..15]` to `seq.to_be_bytes()` if those bytes are currently zero,
/// writes `crc8_maxim(&cdb[0..15])` into `cdb[15]`, and XORs `cdb[1..15]`
/// with `jl_enc_cipher(((r as u16) << 8) | ((r ^ 0xFF) as u16))`.
pub fn encrypt_loader_cdb(cdb: &mut [u8; 16], seq: u32) {
    if cdb[11..15] == [0, 0, 0, 0] {
        cdb[11..15].copy_from_slice(&seq.to_be_bytes());
    }
    let r = crc8_maxim(&cdb[..15]);
    cdb[15] = r;
    let key = ((r as u16) << 8) | ((r ^ 0xFF) as u16);
    jl_enc_cipher(&mut cdb[1..15], key);
}

/// Decrypt a 16-byte JieLi RAM-loader SCSI CDB captured on the wire (test & diagnostic helper).
pub fn decrypt_loader_cdb(cdb: &mut [u8; 16]) {
    let r = cdb[15];
    let key = ((r as u16) << 8) | ((r ^ 0xFF) as u16);
    jl_enc_cipher(&mut cdb[1..15], key);
}

/// Decrypt a pre-XorSwap RAM-loader SCSI Data-In response (`0xcea0f0`).
///
/// The loader places a random seed `r` in the final byte (`buf[len - 1]`) and
/// encrypts `buf[0..len - 1]` with `cd03_cipher(..., ((r as u16) << 8) | (r ^ 0xFF), 0)`.
pub fn decrypt_loader_response(buf: &mut [u8]) {
    if buf.len() < 2 {
        return;
    }
    let last = buf.len() - 1;
    let r = buf[last];
    let key = ((r as u16) << 8) | ((r ^ 0xFF) as u16);
    cd03_cipher(&mut buf[..last], key, 0);
}

/// Extract payload slice from a JieLi `JLFV` container (such as `wl83loader.bin` or `wl83_uboot.bin`),
/// or return `data` unchanged if it is already a flat binary without a `JLFV` header.
pub fn extract_jlfv_entry<'a>(data: &'a [u8], target_name: &str) -> &'a [u8] {
    if data.len() < 0x40 {
        return data;
    }
    let mut hdr = [0u8; 32];
    hdr.copy_from_slice(&data[..32]);
    jl_enc_cipher(&mut hdr, 0xFFFF);
    if &hdr[..4] != b"JLFV" {
        return data;
    }

    let entry_count = u32::from_le_bytes([hdr[12], hdr[13], hdr[14], hdr[15]]) as usize;
    for i in 0..entry_count.min(6) {
        let off = 0x20 + i * 32;
        if off + 32 > data.len() {
            break;
        }
        let mut ent = [0u8; 32];
        ent.copy_from_slice(&data[off..off + 32]);
        jl_enc_cipher(&mut ent, 0xFFFF);
        let name_bytes = &ent[16..32];
        let name_end = name_bytes
            .iter()
            .position(|&b| b == 0 || b == 0xFF)
            .unwrap_or(name_bytes.len());
        if let Ok(name) = std::str::from_utf8(&name_bytes[..name_end]) {
            if name == target_name {
                let foff = u32::from_le_bytes([ent[4], ent[5], ent[6], ent[7]]) as usize;
                let flen = u32::from_le_bytes([ent[8], ent[9], ent[10], ent[11]]) as usize;
                if foff + flen <= data.len() {
                    return &data[foff..foff + flen];
                }
            }
        }
    }
    data
}

const XORSWAP_MAGIC: u32 = 0x2020_1124;
const XORSWAP_LCG_MUL: u64 = 0x5851_F42D_4C95_7F2D;

/// State for `JL_loaderCryptoXorSwap` session data cipher used by WL82/WL83 RAM loaders.
#[derive(Clone, Debug)]
pub struct XorSwapCipher {
    key_crc: u16,
    key16_perm: [u8; 16],
    perm: [u8; 128],
    inv_perm: [u8; 128],
}

impl XorSwapCipher {
    pub fn new(key16: &[u8; 16]) -> Self {
        let key_crc = crc16_ccitt_init(key16, 0);
        let mut state: u64 = key16.iter().map(|&b| b as u64).sum();
        let mut perm = [0u8; 128];
        for (i, slot) in perm.iter_mut().enumerate() {
            *slot = i as u8;
        }
        for i in (1..128).rev() {
            state = state.wrapping_mul(XORSWAP_LCG_MUL).wrapping_add(1);
            let j = ((state as u32) as usize) % (i + 1);
            perm.swap(i, j);
        }
        let mut inv_perm = [0u8; 128];
        for (i, &p) in perm.iter().enumerate() {
            inv_perm[p as usize] = i as u8;
        }
        let key16_perm = Self::permute16(key16, &perm);
        Self {
            key_crc,
            key16_perm,
            perm,
            inv_perm,
        }
    }

    fn permute16(src: &[u8], table: &[u8; 128]) -> [u8; 16] {
        let mut out = [0u8; 16];
        for (byte_i, dst) in out.iter_mut().enumerate() {
            let mut val = 0u8;
            for bit_j in 0..8 {
                let idx = table[byte_i * 8 + bit_j] as usize;
                let bit = (src[idx >> 3] >> (idx & 7)) & 1;
                val |= bit << bit_j;
            }
            *dst = val;
        }
        out
    }

    fn block_mask(offset: u32) -> [u8; 16] {
        let mut seed = offset;
        let mut mask = [0u8; 16];
        let (chunks, _) = mask.as_chunks_mut::<4>();
        for chunk in chunks {
            let c = crc16_ccitt_init(&seed.to_le_bytes(), 0) as u32;
            let w = ((c << 16) | c) ^ XORSWAP_MAGIC;
            *chunk = w.to_le_bytes();
            seed = w;
        }
        mask
    }

    pub fn encrypt(&self, buff: &mut [u8], base_offset: u32) {
        let mut pos = 0usize;
        while pos < buff.len() {
            let chunk_len = (buff.len() - pos).min(16);
            let off = base_offset.wrapping_add(pos as u32);
            let mask = Self::block_mask(off);
            let chunk = &mut buff[pos..pos + chunk_len];
            cd03_cipher(chunk, self.key_crc, off as usize);
            if chunk_len == 16 {
                let p = Self::permute16(chunk, &self.perm);
                for k in 0..16 {
                    chunk[k] = p[k] ^ mask[k] ^ self.key16_perm[k];
                }
            } else {
                for k in 0..chunk_len {
                    chunk[k] ^= mask[k] ^ self.key16_perm[k];
                }
            }
            pos += 16;
        }
    }

    pub fn decrypt(&self, buff: &mut [u8], base_offset: u32) {
        let mut pos = 0usize;
        while pos < buff.len() {
            let chunk_len = (buff.len() - pos).min(16);
            let off = base_offset.wrapping_add(pos as u32);
            let mask = Self::block_mask(off);
            let chunk = &mut buff[pos..pos + chunk_len];
            if chunk_len == 16 {
                let mut xored = [0u8; 16];
                for k in 0..16 {
                    xored[k] = chunk[k] ^ mask[k] ^ self.key16_perm[k];
                }
                let p = Self::permute16(&xored, &self.inv_perm);
                chunk.copy_from_slice(&p);
                cd03_cipher(chunk, self.key_crc, off as usize);
            } else {
                for k in 0..chunk_len {
                    chunk[k] ^= mask[k] ^ self.key16_perm[k];
                }
                cd03_cipher(chunk, self.key_crc, off as usize);
            }
            pos += 16;
        }
    }
}

const AES_SBOX: [u8; 256] = [
    0x63, 0x7c, 0x77, 0x7b, 0xf2, 0x6b, 0x6f, 0xc5, 0x30, 0x01, 0x67, 0x2b, 0xfe, 0xd7, 0xab, 0x76,
    0xca, 0x82, 0xc9, 0x7d, 0xfa, 0x59, 0x47, 0xf0, 0xad, 0xd4, 0xa2, 0xaf, 0x9c, 0xa4, 0x72, 0xc0,
    0xb7, 0xfd, 0x93, 0x26, 0x36, 0x3f, 0xf7, 0xcc, 0x34, 0xa5, 0xe5, 0xf1, 0x71, 0xd8, 0x31, 0x15,
    0x04, 0xc7, 0x23, 0xc3, 0x18, 0x96, 0x05, 0x9a, 0x07, 0x12, 0x80, 0xe2, 0xeb, 0x27, 0xb2, 0x75,
    0x09, 0x83, 0x2c, 0x1a, 0x1b, 0x6e, 0x5a, 0xa0, 0x52, 0x3b, 0xd6, 0xb3, 0x29, 0xe3, 0x2f, 0x84,
    0x53, 0xd1, 0x00, 0xed, 0x20, 0xfc, 0xb1, 0x5b, 0x6a, 0xcb, 0xbe, 0x39, 0x4a, 0x4c, 0x58, 0xcf,
    0xd0, 0xef, 0xaa, 0xfb, 0x43, 0x4d, 0x33, 0x85, 0x45, 0xf9, 0x02, 0x7f, 0x50, 0x3c, 0x9f, 0xa8,
    0x51, 0xa3, 0x40, 0x8f, 0x92, 0x9d, 0x38, 0xf5, 0xbc, 0xb6, 0xda, 0x21, 0x10, 0xff, 0xf3, 0xd2,
    0xcd, 0x0c, 0x13, 0xec, 0x5f, 0x97, 0x44, 0x17, 0xc4, 0xa7, 0x7e, 0x3d, 0x64, 0x5d, 0x19, 0x73,
    0x60, 0x81, 0x4f, 0xdc, 0x22, 0x2a, 0x90, 0x88, 0x46, 0xee, 0xb8, 0x14, 0xde, 0x5e, 0x0b, 0xdb,
    0xe0, 0x32, 0x3a, 0x0a, 0x49, 0x06, 0x24, 0x5c, 0xc2, 0xd3, 0xac, 0x62, 0x91, 0x95, 0xe4, 0x79,
    0xe7, 0xc8, 0x37, 0x6d, 0x8d, 0xd5, 0x4e, 0xa9, 0x6c, 0x56, 0xf4, 0xea, 0x65, 0x7a, 0xae, 0x08,
    0xba, 0x78, 0x25, 0x2e, 0x1c, 0xa6, 0xb4, 0xc6, 0xe8, 0xdd, 0x74, 0x1f, 0x4b, 0xbd, 0x8b, 0x8a,
    0x70, 0x3e, 0xb5, 0x66, 0x48, 0x03, 0xf6, 0x0e, 0x61, 0x35, 0x57, 0xb9, 0x86, 0xc1, 0x1d, 0x9e,
    0xe1, 0xf8, 0x98, 0x11, 0x69, 0xd9, 0x8e, 0x94, 0x9b, 0x1e, 0x87, 0xe9, 0xce, 0x55, 0x28, 0xdf,
    0x8c, 0xa1, 0x89, 0x0d, 0xbf, 0xe6, 0x42, 0x68, 0x41, 0x99, 0x2d, 0x0f, 0xb0, 0x54, 0xbb, 0x16,
];

const AES_INV_SBOX: [u8; 256] = [
    0x52, 0x09, 0x6a, 0xd5, 0x30, 0x36, 0xa5, 0x38, 0xbf, 0x40, 0xa3, 0x9e, 0x81, 0xf3, 0xd7, 0xfb,
    0x7c, 0xe3, 0x39, 0x82, 0x9b, 0x2f, 0xff, 0x87, 0x34, 0x8e, 0x43, 0x44, 0xc4, 0xde, 0xe9, 0xcb,
    0x54, 0x7b, 0x94, 0x32, 0xa6, 0xc2, 0x23, 0x3d, 0xee, 0x4c, 0x95, 0x0b, 0x42, 0xfa, 0xc3, 0x4e,
    0x08, 0x2e, 0xa1, 0x66, 0x28, 0xd9, 0x24, 0xb2, 0x76, 0x5b, 0xa2, 0x49, 0x6d, 0x8b, 0xd1, 0x25,
    0x72, 0xf8, 0xf6, 0x64, 0x86, 0x68, 0x98, 0x16, 0xd4, 0xa4, 0x5c, 0xcc, 0x5d, 0x65, 0xb6, 0x92,
    0x6c, 0x70, 0x48, 0x50, 0xfd, 0xed, 0xb9, 0xda, 0x5e, 0x15, 0x46, 0x57, 0xa7, 0x8d, 0x9d, 0x84,
    0x90, 0xd8, 0xab, 0x00, 0x8c, 0xbc, 0xd3, 0x0a, 0xf7, 0xe4, 0x58, 0x05, 0xb8, 0xb3, 0x45, 0x06,
    0xd0, 0x2c, 0x1e, 0x8f, 0xca, 0x3f, 0x0f, 0x02, 0xc1, 0xaf, 0xbd, 0x03, 0x01, 0x13, 0x8a, 0x6b,
    0x3a, 0x91, 0x11, 0x41, 0x4f, 0x67, 0xdc, 0xea, 0x97, 0xf2, 0xcf, 0xce, 0xf0, 0xb4, 0xe6, 0x73,
    0x96, 0xac, 0x74, 0x22, 0xe7, 0xad, 0x35, 0x85, 0xe2, 0xf9, 0x37, 0xe8, 0x1c, 0x75, 0xdf, 0x6e,
    0x47, 0xf1, 0x1a, 0x71, 0x1d, 0x29, 0xc5, 0x89, 0x6f, 0xb7, 0x62, 0x0e, 0xaa, 0x18, 0xbe, 0x1b,
    0xfc, 0x56, 0x3e, 0x4b, 0xc6, 0xd2, 0x79, 0x20, 0x9a, 0xdb, 0xc0, 0xfe, 0x78, 0xcd, 0x5a, 0xf4,
    0x1f, 0xdd, 0xa8, 0x33, 0x88, 0x07, 0xc7, 0x31, 0xb1, 0x12, 0x10, 0x59, 0x27, 0x80, 0xec, 0x5f,
    0x60, 0x51, 0x7f, 0xa9, 0x19, 0xb5, 0x4a, 0x0d, 0x2d, 0xe5, 0x7a, 0x9f, 0x93, 0xc9, 0x9c, 0xef,
    0xa0, 0xe0, 0x3b, 0x4d, 0xae, 0x2a, 0xf5, 0xb0, 0xc8, 0xeb, 0xbb, 0x3c, 0x83, 0x53, 0x99, 0x61,
    0x17, 0x2b, 0x04, 0x7e, 0xba, 0x77, 0xd6, 0x26, 0xe1, 0x69, 0x14, 0x63, 0x55, 0x21, 0x0c, 0x7d,
];

const AES_RCON: [u8; 10] = [0x01, 0x02, 0x04, 0x08, 0x10, 0x20, 0x40, 0x80, 0x1b, 0x36];

#[inline]
fn xtime(x: u8) -> u8 {
    (x << 1) ^ (((x >> 7) & 1) * 0x1b)
}

#[inline]
fn gf_mul(mut a: u8, mut b: u8) -> u8 {
    let mut p = 0u8;
    for _ in 0..8 {
        if (b & 1) != 0 {
            p ^= a;
        }
        a = xtime(a);
        b >>= 1;
    }
    p
}

fn aes128_expand_key(key: &[u8; 16]) -> [[u8; 16]; 11] {
    let mut rk = [[0u8; 16]; 11];
    rk[0] = *key;
    for round in 1..=10 {
        let prev = rk[round - 1];
        let mut next = [0u8; 16];
        next[0] = prev[0] ^ AES_SBOX[prev[13] as usize] ^ AES_RCON[round - 1];
        next[1] = prev[1] ^ AES_SBOX[prev[14] as usize];
        next[2] = prev[2] ^ AES_SBOX[prev[15] as usize];
        next[3] = prev[3] ^ AES_SBOX[prev[12] as usize];
        for i in 4..16 {
            next[i] = prev[i] ^ next[i - 4];
        }
        rk[round] = next;
    }
    rk
}

fn aes128_encrypt_block_rk(block: &mut [u8; 16], rk: &[[u8; 16]; 11]) {
    for (b, &k) in block.iter_mut().zip(&rk[0]) {
        *b ^= k;
    }
    for (round, round_key) in rk.iter().enumerate().skip(1) {
        for b in block.iter_mut() {
            *b = AES_SBOX[*b as usize];
        }
        // ShiftRows
        let t = block[1];
        block[1] = block[5];
        block[5] = block[9];
        block[9] = block[13];
        block[13] = t;
        block.swap(2, 10);
        block.swap(6, 14);
        let t = block[15];
        block[15] = block[11];
        block[11] = block[7];
        block[7] = block[3];
        block[3] = t;

        if round < 10 {
            for c in 0..4 {
                let i = c * 4;
                let (s0, s1, s2, s3) = (block[i], block[i + 1], block[i + 2], block[i + 3]);
                let t = s0 ^ s1 ^ s2 ^ s3;
                block[i] ^= t ^ xtime(s0 ^ s1);
                block[i + 1] ^= t ^ xtime(s1 ^ s2);
                block[i + 2] ^= t ^ xtime(s2 ^ s3);
                block[i + 3] ^= t ^ xtime(s3 ^ s0);
            }
        }
        for (b, &k) in block.iter_mut().zip(round_key) {
            *b ^= k;
        }
    }
}

fn aes128_decrypt_block_rk(block: &mut [u8; 16], rk: &[[u8; 16]; 11]) {
    for (b, &k) in block.iter_mut().zip(&rk[10]) {
        *b ^= k;
    }
    for round in (0..10).rev() {
        // InvShiftRows
        let t = block[13];
        block[13] = block[9];
        block[9] = block[5];
        block[5] = block[1];
        block[1] = t;
        block.swap(2, 10);
        block.swap(6, 14);
        let t = block[3];
        block[3] = block[7];
        block[7] = block[11];
        block[11] = block[15];
        block[15] = t;

        for b in block.iter_mut() {
            *b = AES_INV_SBOX[*b as usize];
        }
        for (b, &k) in block.iter_mut().zip(&rk[round]) {
            *b ^= k;
        }
        if round > 0 {
            for c in 0..4 {
                let i = c * 4;
                let (s0, s1, s2, s3) = (block[i], block[i + 1], block[i + 2], block[i + 3]);
                block[i] =
                    gf_mul(s0, 0x0e) ^ gf_mul(s1, 0x0b) ^ gf_mul(s2, 0x0d) ^ gf_mul(s3, 0x09);
                block[i + 1] =
                    gf_mul(s0, 0x09) ^ gf_mul(s1, 0x0e) ^ gf_mul(s2, 0x0b) ^ gf_mul(s3, 0x0d);
                block[i + 2] =
                    gf_mul(s0, 0x0d) ^ gf_mul(s1, 0x09) ^ gf_mul(s2, 0x0e) ^ gf_mul(s3, 0x0b);
                block[i + 3] =
                    gf_mul(s0, 0x0b) ^ gf_mul(s1, 0x0d) ^ gf_mul(s2, 0x09) ^ gf_mul(s3, 0x0e);
            }
        }
    }
}

// Vendor `isd_download.exe` hex-decodes `"38CD0C9F8F86BFFF62057F8E4E95889F"` and
// unmasks it with `cd03_cipher(..., 0x7117, 0x7117)` -> `"jielikeji2010ipo"`.
const JL_AES_MASTER_KEY: [u8; 16] = *b"jielikeji2010ipo";

/// State for `JL_loaderCryptoAes` (`0xceaac0`) used by WL82 (`cipher_type = 0 / 2 / 5+`).
#[derive(Clone, Debug)]
pub struct AesLoaderCipher {
    key_crc: u16,
    round_keys: [[u8; 16]; 11],
}

impl AesLoaderCipher {
    pub fn new(key16: &[u8; 16]) -> Self {
        let key_crc = crc16_ccitt_init(key16, 0);
        let master_rk = aes128_expand_key(&JL_AES_MASTER_KEY);
        let mut derived = *key16;
        aes128_encrypt_block_rk(&mut derived, &master_rk);
        cd03_cipher(&mut derived, 0x1124, 0x2020);
        Self {
            key_crc,
            round_keys: aes128_expand_key(&derived),
        }
    }

    pub fn encrypt(&self, buff: &mut [u8], base_offset: u32) {
        let mut pos = 0usize;
        while pos + 16 <= buff.len() {
            let off = base_offset.wrapping_add(pos as u32);
            let iv = XorSwapCipher::block_mask(off);
            let mut blk = [0u8; 16];
            blk.copy_from_slice(&buff[pos..pos + 16]);
            cd03_cipher(&mut blk, self.key_crc, off as usize);
            for k in 0..16 {
                blk[k] ^= iv[k];
            }
            aes128_encrypt_block_rk(&mut blk, &self.round_keys);
            buff[pos..pos + 16].copy_from_slice(&blk);
            pos += 16;
        }
    }

    pub fn decrypt(&self, buff: &mut [u8], base_offset: u32) {
        let mut pos = 0usize;
        while pos + 16 <= buff.len() {
            let off = base_offset.wrapping_add(pos as u32);
            let iv = XorSwapCipher::block_mask(off);
            let mut blk = [0u8; 16];
            blk.copy_from_slice(&buff[pos..pos + 16]);
            aes128_decrypt_block_rk(&mut blk, &self.round_keys);
            for k in 0..16 {
                blk[k] ^= iv[k];
            }
            cd03_cipher(&mut blk, self.key_crc, off as usize);
            buff[pos..pos + 16].copy_from_slice(&blk);
            pos += 16;
        }
    }
}

/// Active payload cipher for a JieLi RAM-loader SCSI session (`0xF5 0x00` / `0xF5 0x01`).
#[derive(Clone, Debug, Default)]
pub enum JlLoaderCrypto {
    #[default]
    None,
    XorSwap(Box<XorSwapCipher>),
    Aes(Box<AesLoaderCipher>),
}

impl JlLoaderCrypto {
    pub fn encrypt(&self, buff: &mut [u8], base_offset: u32) {
        match self {
            Self::None => {}
            Self::XorSwap(c) => c.encrypt(buff, base_offset),
            Self::Aes(c) => c.encrypt(buff, base_offset),
        }
    }

    pub fn decrypt(&self, buff: &mut [u8], base_offset: u32) {
        match self {
            Self::None => {}
            Self::XorSwap(c) => c.decrypt(buff, base_offset),
            Self::Aes(c) => c.decrypt(buff, base_offset),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc8_maxim_standard_vector() {
        assert_eq!(crc8_maxim(b"123456789"), 0xA1);
        assert_eq!(crc8_maxim(&[]), 0x00);
    }

    #[test]
    fn sfc_cipher_roundtrip() {
        let original = b"Hello World 1234567890!";
        let mut buf = original.to_vec();
        jl_sfc_cipher(&mut buf, 0, 0xFFFF, 32);
        let hex_str: String = buf.iter().map(|b| format!("{:02x}", b)).collect();
        assert_eq!(hex_str, "b7baf373701e2b9782adc747ff8f68a33a280b40e8b306");
        jl_sfc_cipher(&mut buf, 0, 0xFFFF, 32);
        assert_eq!(&buf, original);
    }

    #[test]
    fn mengli_crc_cipher_vector() {
        let original = b"Hello World 12345678901234567890";
        let mut buf = original.to_vec();
        jl_crc_cipher(&mut buf, 0xFFFFFFFF);
        assert_eq!(
            buf,
            vec![
                103, 193, 237, 160, 33, 225, 10, 133, 156, 206, 210, 134, 24, 184, 231, 195, 54,
                178, 220, 217, 246, 186, 187, 38, 142, 210, 232, 42, 231, 192, 127, 11
            ]
        );
    }

    #[test]
    fn loader_cdb_decrypt_and_reencrypt_captured_f500() {
        // Captured wire packet #150 from vendor isd_download.exe (seq = 0x76).
        let captured: [u8; 16] = [
            0xF5, 0x34, 0x49, 0xB3, 0x66, 0xCC, 0x98, 0x11, 0x03, 0x27, 0x4E, 0xBD, 0x7A, 0xD5,
            0xFD, 0xCB,
        ];
        let mut plain = captured;
        decrypt_loader_cdb(&mut plain);
        assert_eq!(plain[0], 0xF5);
        assert_eq!(plain[1], 0x00);
        assert_eq!(&plain[2..11], &[0u8; 9]);
        let seq = u32::from_be_bytes([plain[11], plain[12], plain[13], plain[14]]);
        assert_eq!(crc8_maxim(&plain[..15]), captured[15]);

        let mut reencrypted = [0u8; 16];
        reencrypted[0] = 0xF5;
        reencrypted[1] = 0x00;
        encrypt_loader_cdb(&mut reencrypted, seq);
        assert_eq!(reencrypted, captured);
    }

    #[test]
    fn xorswap_cipher_roundtrip_all_sizes_and_offsets() {
        let key16: [u8; 16] = [
            0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0xA1, 0xB2, 0xC3, 0xD4, 0xE5, 0xF6,
            0x07, 0x18,
        ];
        let cipher = XorSwapCipher::new(&key16);

        for (len, offset) in [(16, 0u32), (53, 0x7100), (512, 0x1000), (4096, 0x0010_3000)] {
            let orig: Vec<u8> = (0..len).map(|i| ((i * 37 + 13) & 0xFF) as u8).collect();
            let mut buf = orig.clone();
            cipher.encrypt(&mut buf, offset);
            assert_ne!(buf, orig, "ciphertext must differ for len={}", len);
            cipher.decrypt(&mut buf, offset);
            assert_eq!(buf, orig, "roundtrip mismatch for len={}", len);
        }
    }

    #[test]
    fn cd03_cipher_is_involutory() {
        let orig = b"JieLi CD03 stream cipher test payload!";
        let mut buf = orig.to_vec();
        cd03_cipher(&mut buf, 0x5A3C, 0);
        assert_ne!(&buf[..], &orig[..]);
        cd03_cipher(&mut buf, 0x5A3C, 0);
        assert_eq!(&buf[..], &orig[..]);
    }

    #[test]
    fn aes128_fips197_kat_and_loader_aes_roundtrip() {
        let key: [u8; 16] = [
            0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d,
            0x0e, 0x0f,
        ];
        let pt: [u8; 16] = [
            0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd,
            0xee, 0xff,
        ];
        let expected_ct: [u8; 16] = [
            0x69, 0xc4, 0xe0, 0xd8, 0x6a, 0x7b, 0x04, 0x30, 0xd8, 0xcd, 0xb7, 0x80, 0x70, 0xb4,
            0xc5, 0x5a,
        ];
        let rk = aes128_expand_key(&key);
        let mut blk = pt;
        aes128_encrypt_block_rk(&mut blk, &rk);
        assert_eq!(blk, expected_ct);
        aes128_decrypt_block_rk(&mut blk, &rk);
        assert_eq!(blk, pt);

        let cipher = AesLoaderCipher::new(&key);
        for (len, offset) in [(16, 0u32), (512, 0x1000), (4096, 0x0025_0000)] {
            let orig: Vec<u8> = (0..len).map(|i| ((i * 53 + 7) & 0xFF) as u8).collect();
            let mut buf = orig.clone();
            cipher.encrypt(&mut buf, offset);
            assert_ne!(buf, orig);
            cipher.decrypt(&mut buf, offset);
            assert_eq!(buf, orig);
        }
    }
}
