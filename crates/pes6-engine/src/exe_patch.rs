//! Detect whether PES6.exe has the ml5000 patch (Master League ids 4784–4999), the same
//! check PES 6 Editor AIo does (`MlExePatches.statusMl5000`): the 4784 limit (`0x12B0`)
//! becomes 5000 (`0x1388`, or `0x1387` before a `jbe`) at 42 known places.

use std::path::{Path, PathBuf};

const VA_TO_FILE: u64 = 0x400C00;
const SITES_16: [u64; 18] = [
    0x68E2C6, 0x6ABEA3, 0x6AC3A7, 0x69098A, 0x6BE173, 0x68B961, 0x6AC5EE, 0x6AC6FA, 0x68D06A,
    0x6A99B3, 0x6A99D1, 0x6A9A5B, 0x6AB18B, 0x6AB328, 0x47EC63, 0x69CCE6, 0x69CD0E, 0x69CF20,
];
const SITES_16_JBE: [u64; 13] = [
    0x6890E3, 0x68BBA7, 0x6F49F3, 0x6F5CEA, 0x6F5DB8, 0x6F5E43, 0x6F5F97, 0x6F6148, 0x6F6907,
    0x6F6A04, 0x6F6B73, 0x6F6E03, 0x6F7083,
];
const SITES_32: [u64; 11] = [
    0x6AB963, 0x6AB25C, 0x6AB3D5, 0x6A9984, 0x6AB136, 0x6AE66D, 0x6E2102, 0xB35C40, 0xB35DF8,
    0xB361E0, 0xB36398,
];
/// Optional site (some PES6.exe builds differ there).
const OPTIONAL_SITE: u64 = 0x47EC63;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ml5000Status {
    Patched,
    Unpatched,
    /// Not a known PES6.exe layout (or file not readable).
    Unknown,
}

/// Status of the ml5000 patch in the PES6.exe bytes.
pub fn ml5000_status_bytes(exe: &[u8]) -> Ml5000Status {
    let read = |va: u64, n: usize| -> Option<&[u8]> {
        let off = va.checked_sub(VA_TO_FILE)? as usize;
        exe.get(off..off + n)
    };
    let (mut applicable, mut patched) = (0usize, 0usize);
    let mut check = |va: u64, old: &[u8], new: &[u8]| -> bool {
        match read(va, old.len()) {
            Some(cur) if cur == new => {
                applicable += 1;
                patched += 1;
                true
            }
            Some(cur) if cur == old => {
                applicable += 1;
                true
            }
            _ => va == OPTIONAL_SITE,
        }
    };
    for va in SITES_16 {
        if !check(va, &[0xB0, 0x12], &[0x88, 0x13]) {
            return Ml5000Status::Unknown;
        }
    }
    for va in SITES_16_JBE {
        if !check(va, &[0xB0, 0x12], &[0x87, 0x13]) {
            return Ml5000Status::Unknown;
        }
    }
    for va in SITES_32 {
        if !check(va, &[0xB0, 0x12, 0, 0], &[0x88, 0x13, 0, 0]) {
            return Ml5000Status::Unknown;
        }
    }
    if applicable > 0 && patched == applicable {
        Ml5000Status::Patched
    } else {
        Ml5000Status::Unpatched
    }
}

pub fn ml5000_status(exe: &Path) -> Ml5000Status {
    match std::fs::read(exe) {
        Ok(b) => ml5000_status_bytes(&b),
        Err(_) => Ml5000Status::Unknown,
    }
}

/// Look for PES6.exe near an Option File (`…/<game>/save/folder1/KONAMI-…` layouts and
/// the folder of the Option File itself and its parents).
pub fn guess_pes6_exe(option_file: &Path) -> Option<PathBuf> {
    let mut dir = option_file.parent();
    for _ in 0..5 {
        let d = dir?;
        for name in ["PES6.exe", "pes6.exe", "PES6.EXE"] {
            let c = d.join(name);
            if c.is_file() {
                return Some(c);
            }
        }
        dir = d.parent();
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn exe_with(limit16: [u8; 2], jbe: [u8; 2], limit32: [u8; 4]) -> Vec<u8> {
        let mut b = vec![0xCCu8; 0xB40000];
        for va in SITES_16 {
            let o = (va - VA_TO_FILE) as usize;
            b[o..o + 2].copy_from_slice(&limit16);
        }
        for va in SITES_16_JBE {
            let o = (va - VA_TO_FILE) as usize;
            b[o..o + 2].copy_from_slice(&jbe);
        }
        for va in SITES_32 {
            let o = (va - VA_TO_FILE) as usize;
            b[o..o + 4].copy_from_slice(&limit32);
        }
        b
    }

    #[test]
    fn detects_patched_unpatched_and_unknown() {
        let clean = exe_with([0xB0, 0x12], [0xB0, 0x12], [0xB0, 0x12, 0, 0]);
        assert_eq!(ml5000_status_bytes(&clean), Ml5000Status::Unpatched);
        let patched = exe_with([0x88, 0x13], [0x87, 0x13], [0x88, 0x13, 0, 0]);
        assert_eq!(ml5000_status_bytes(&patched), Ml5000Status::Patched);
        assert_eq!(ml5000_status_bytes(&[0u8; 100]), Ml5000Status::Unknown);
    }
}
