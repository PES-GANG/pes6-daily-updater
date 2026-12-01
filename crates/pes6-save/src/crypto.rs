//! PES 6 PC Option File encryption, decryption, and checksum routines.
//!
//! PES 6 PC saves (`KONAMI-WIN32PES6OPT` / `KONAMI-WIN32WEXUOPT`) are
//! 1,191,936 bytes long and protected in two layers:
//! 1. Whole-file rolling XOR with `OF_KEY_PC` (period 256).
//! 2. Per-block 32-bit cipher on blocks 1..10 using `OF_KEY` (period 446)
//!    and magic constant `0x7AB3684C`, plus a 32-bit additive checksum stored
//!    at `block_start - 8` for all 10 blocks.

use crate::constants::{OF_BLOCK, OF_BLOCK_SIZE, OF_BYTE_LENGTH, OF_KEY, OF_KEY_PC};

const CIPHER_MAGIC: u32 = 0x7AB3_684C;

/// Apply the 256-byte PC XOR layer in-place (self-inverse).
pub fn xor_pc_layer(data: &mut [u8]) {
    debug_assert_eq!(data.len(), OF_BYTE_LENGTH);
    for (i, byte) in data.iter_mut().enumerate() {
        *byte ^= OF_KEY_PC[i & 0xFF];
    }
}

/// Decrypt blocks 1..10 in-place (expects the PC XOR layer to already be removed).
pub fn decrypt_blocks(data: &mut [u8]) {
    for block_idx in 1..OF_BLOCK.len() {
        let start = OF_BLOCK[block_idx];
        let end = start + OF_BLOCK_SIZE[block_idx];
        let mut k = 0usize;
        let mut a = start;
        while a + 3 < end {
            let c = u32::from_le_bytes([data[a], data[a + 1], data[a + 2], data[a + 3]]);
            let p = c.wrapping_sub(OF_KEY[k]).wrapping_add(CIPHER_MAGIC) ^ CIPHER_MAGIC;
            data[a..a + 4].copy_from_slice(&p.to_le_bytes());
            k = (k + 1) % OF_KEY.len();
            a += 4;
        }
    }
}

/// Encrypt blocks 1..10 in-place (before writing checksums and applying PC XOR).
pub fn encrypt_blocks(data: &mut [u8]) {
    for block_idx in 1..OF_BLOCK.len() {
        let start = OF_BLOCK[block_idx];
        let end = start + OF_BLOCK_SIZE[block_idx];
        let mut k = 0usize;
        let mut a = start;
        while a + 3 < end {
            let p = u32::from_le_bytes([data[a], data[a + 1], data[a + 2], data[a + 3]]);
            let c = OF_KEY[k].wrapping_add((p ^ CIPHER_MAGIC).wrapping_sub(CIPHER_MAGIC));
            data[a..a + 4].copy_from_slice(&c.to_le_bytes());
            k = (k + 1) % OF_KEY.len();
            a += 4;
        }
    }
}

/// Recompute and write all 10 block checksums (expects encrypted blocks, before PC XOR).
pub fn update_checksums(data: &mut [u8]) {
    for block_idx in 0..OF_BLOCK.len() {
        let start = OF_BLOCK[block_idx];
        let end = start + OF_BLOCK_SIZE[block_idx];
        let mut sum: u32 = 0;
        let mut a = start;
        while a + 3 < end {
            let w = u32::from_le_bytes([data[a], data[a + 1], data[a + 2], data[a + 3]]);
            sum = sum.wrapping_add(w);
            a += 4;
        }
        data[start - 8..start - 4].copy_from_slice(&sum.to_le_bytes());
    }
}

/// Verify all 10 block checksums on an encrypted buffer (PC XOR already removed).
pub fn verify_checksums(data: &[u8]) -> Result<(), usize> {
    for block_idx in 0..OF_BLOCK.len() {
        let start = OF_BLOCK[block_idx];
        let end = start + OF_BLOCK_SIZE[block_idx];
        let mut sum: u32 = 0;
        let mut a = start;
        while a + 3 < end {
            let w = u32::from_le_bytes([data[a], data[a + 1], data[a + 2], data[a + 3]]);
            sum = sum.wrapping_add(w);
            a += 4;
        }
        let stored = u32::from_le_bytes([
            data[start - 8],
            data[start - 7],
            data[start - 6],
            data[start - 5],
        ]);
        if stored != sum {
            return Err(block_idx);
        }
    }
    Ok(())
}

/// Full decrypt from raw PC file bytes to editable decrypted memory.
pub fn decrypt_pc_option_file(data: &mut [u8]) {
    xor_pc_layer(data);
    decrypt_blocks(data);
}

/// Full encrypt from editable decrypted memory to raw PC file bytes.
pub fn encrypt_pc_option_file(data: &mut [u8]) {
    // Standard PES 6 Option File edit flags (matches Compulsion/PESFan Editor).
    data[45] = 1;
    data[46] = 1;
    data[5938] = 1;
    data[5939] = 1;
    encrypt_blocks(data);
    update_checksums(data);
    xor_pc_layer(data);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_encrypt_decrypt_is_exact() {
        let mut buf = vec![0u8; OF_BYTE_LENGTH];
        for (i, b) in buf.iter_mut().enumerate() {
            *b = ((i * 31 + 17) & 0xFF) as u8;
        }
        // Set edit flags as encrypt_pc_option_file does so we can compare exact bytes
        buf[45] = 1;
        buf[46] = 1;
        buf[5938] = 1;
        buf[5939] = 1;
        let original = buf.clone();

        encrypt_pc_option_file(&mut buf);
        assert_ne!(buf, original);

        // Verify checksums before decrypting blocks
        xor_pc_layer(&mut buf);
        assert!(verify_checksums(&buf).is_ok());
        decrypt_blocks(&mut buf);

        // Compare all block payloads (checksum header bytes outside blocks were updated)
        for idx in 1..OF_BLOCK.len() {
            let s = OF_BLOCK[idx];
            let e = s + OF_BLOCK_SIZE[idx];
            assert_eq!(&buf[s..e], &original[s..e], "block {idx} mismatch");
        }
    }
}
