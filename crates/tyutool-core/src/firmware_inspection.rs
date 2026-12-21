//! Read-only metadata for the desktop flash planner. Never expose file contents.
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::{self, Read};
use std::path::Path;

use crate::plugins::jieli::crypto::{crc16_ccitt_init, jl_enc_cipher};

/// Confidence level of [`FirmwareInspection::detected_chip`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts-rs", ts(export, export_to = "../../../src/bindings/"))]
#[serde(rename_all = "lowercase")]
pub enum FirmwareDetectionConfidence {
    /// Verified from a binary image header or container format (e.g. ESP image header, JieLi SDFILE).
    High,
    /// Inferred from an unambiguous token in the filename when the binary header is generic.
    Medium,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
#[cfg_attr(
    feature = "ts-rs",
    ts(
        export,
        export_to = "../../../src/bindings/",
        optional_fields = nullable
    )
)]
#[serde(rename_all = "camelCase")]
pub struct FirmwareInspection {
    #[cfg_attr(feature = "ts-rs", ts(type = "number"))]
    pub size: u64,
    pub sha256: String,
    pub esp_id: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detected_chip: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detected_confidence: Option<FirmwareDetectionConfidence>,
}

fn esp_chip_for_id(id: u16) -> Option<&'static str> {
    match id {
        0 => Some("esp32"),
        5 => Some("esp32c3"),
        9 => Some("esp32s3"),
        13 => Some("esp32c6"),
        18 => Some("esp32p4"),
        _ => None,
    }
}

/// Inspect the first 256 bytes for a JieLi `SDFILE_HEAD_V2` packaged flash image
/// (root entry 0 decrypts to `uboot.boot` with valid CRC16, and `FLASH_HEAD_V2`
/// carries the chip marker `AC791N` / `0x10` for WL82 or `AC792N` / `0x1B` for WL83).
fn detect_jieli_sdfile(header: &[u8], total_size: u64) -> Option<&'static str> {
    if total_size < 0x100 || header.len() < 0x40 {
        return None;
    }
    let mut ent0 = [0u8; 32];
    ent0.copy_from_slice(&header[0x20..0x40]);
    jl_enc_cipher(&mut ent0, 0xFFFF);
    let stored_crc = u16::from_le_bytes([ent0[0], ent0[1]]);
    let calc_crc = crc16_ccitt_init(&ent0[2..], 0);
    if stored_crc != calc_crc || !ent0[16..].starts_with(b"uboot.boot\0") {
        return None;
    }
    let uboot_addr = u32::from_le_bytes([ent0[4], ent0[5], ent0[6], ent0[7]]) as u64;
    let uboot_len = u32::from_le_bytes([ent0[8], ent0[9], ent0[10], ent0[11]]) as u64;
    if uboot_addr.saturating_add(uboot_len) > total_size {
        return None;
    }

    let pid_ascii = &header[16..32];
    if pid_ascii.windows(5).any(|w| w == b"AC792") {
        return Some("jieli-wl83");
    }
    if pid_ascii.windows(5).any(|w| w == b"AC791") {
        return Some("jieli-wl82");
    }

    let mut fh = [0u8; 32];
    fh.copy_from_slice(&header[0..32]);
    jl_enc_cipher(&mut fh, 0xFFFF);
    let fh_crc = u16::from_le_bytes([fh[0], fh[1]]);
    if fh_crc == crc16_ccitt_init(&fh[2..], 0) {
        return match fh[12] {
            0x1B => Some("jieli-wl83"),
            0x10 => Some("jieli-wl82"),
            _ => None,
        };
    }
    None
}

/// Low-risk filename token heuristic used only as `Medium` confidence when the
/// binary header carries no recognizable chip signature. Returns `None` if zero
/// or multiple distinct chips match.
pub fn detect_chip_from_filename(path: &Path) -> Option<&'static str> {
    let stem = path.file_stem()?.to_str()?;
    let upper = stem.to_ascii_uppercase();
    // Split on common delimiters, keeping both individual tokens and adjacent
    // hyphenated pairs (e.g. `ESP32-S3`, `T3-U`, `T5-E1`, `JIELI-WL82`).
    let raw_tokens: Vec<&str> = upper
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|t| !t.is_empty())
        .collect();
    if raw_tokens.is_empty() {
        return None;
    }

    let mut matched: Option<&'static str> = None;
    let mut record = |chip: &'static str| -> bool {
        match matched {
            None => {
                matched = Some(chip);
                true
            }
            Some(prev) if prev == chip => true,
            Some(_) => false,
        }
    };

    let mut i = 0;
    while i < raw_tokens.len() {
        let tok = raw_tokens[i];
        let next = raw_tokens.get(i + 1).copied();
        let (chip, step) = match (tok, next) {
            ("ESP32", Some("S3")) => (Some("esp32s3"), 2),
            ("ESP32", Some("C3")) => (Some("esp32c3"), 2),
            ("ESP32", Some("C6")) => (Some("esp32c6"), 2),
            ("ESP32", Some("P4")) => (Some("esp32p4"), 2),
            ("JIELI", Some("WL82")) => (Some("jieli-wl82"), 2),
            ("JIELI", Some("WL83")) => (Some("jieli-wl83"), 2),
            ("T5", Some("E1" | "E2" | "E3")) => (Some("t5ai"), 2),
            ("T3", Some("U" | "E2" | "2S" | "3S")) => (Some("t3"), 2),
            ("T2", Some("U")) => (Some("t2"), 2),
            ("T1", Some("U" | "2S" | "3S")) => (Some("t1"), 2),
            ("T9", Some("E1")) => (Some("t9"), 2),
            ("ESP32S3", _) => (Some("esp32s3"), 1),
            ("ESP32C3", _) => (Some("esp32c3"), 1),
            ("ESP32C6", _) => (Some("esp32c6"), 1),
            ("ESP32P4", _) => (Some("esp32p4"), 1),
            ("ESP32", _) => (Some("esp32"), 1),
            ("T5AI" | "BK7258", _) => (Some("t5ai"), 1),
            ("T3" | "BK7236", _) => (Some("t3"), 1),
            ("T2", _) => (Some("t2"), 1),
            ("T1" | "BK7238", _) => (Some("t1"), 1),
            ("T9", _) => (Some("t9"), 1),
            ("BK7231N" | "CB3S" | "CB2S" | "CBU" | "CB3L" | "CB2L" | "WB3S", _) => {
                (Some("bk7231n"), 1)
            }
            ("GD32VW553", _) => (Some("gd32vw553"), 1),
            ("LN882H" | "LN882HKI", _) => (Some("ln882h"), 1),
            ("RTL8711DAF" | "WBR3" | "WBR2" | "WBRU", _) => (Some("rtl8711daf"), 1),
            ("WL82" | "AC791" | "AC791N" | "AC7911B" | "AC7916A", _) => (Some("jieli-wl82"), 1),
            ("WL83" | "AC792" | "AC792N" | "AC7925B" | "AC7926A", _) => (Some("jieli-wl83"), 1),
            _ => (None, 1),
        };
        if let Some(c) = chip {
            if !record(c) {
                return None;
            }
        }
        i += step;
    }

    matched
}

pub fn inspect_firmware(path: &Path) -> io::Result<FirmwareInspection> {
    let mut file = std::fs::File::open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("expected a firmware file"));
    }
    let mut hash = Sha256::new();
    let mut buffer = [0; 65536];
    let mut header = [0u8; 256];
    let mut size = 0u64;
    loop {
        let n = file.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        if size < header.len() as u64 {
            let start = size as usize;
            let count = n.min(header.len() - start);
            header[start..start + count].copy_from_slice(&buffer[..count]);
        }
        hash.update(&buffer[..n]);
        size += n as u64;
    }
    // esp_image_header_t, as used by espflash's IDF image format.
    let esp_id = (size >= 24
        && header[0] == 0xe9
        && (1..=16).contains(&header[1])
        && header[2] <= 3
        && header[23] <= 1)
        .then(|| u16::from_le_bytes([header[12], header[13]]));

    let (detected_chip, detected_confidence) = if let Some(chip) = esp_id.and_then(esp_chip_for_id)
    {
        (
            Some(chip.to_string()),
            Some(FirmwareDetectionConfidence::High),
        )
    } else if let Some(chip) = detect_jieli_sdfile(&header, size) {
        (
            Some(chip.to_string()),
            Some(FirmwareDetectionConfidence::High),
        )
    } else if let Some(chip) = detect_chip_from_filename(path) {
        (
            Some(chip.to_string()),
            Some(FirmwareDetectionConfidence::Medium),
        )
    } else {
        (None, None)
    };

    Ok(FirmwareInspection {
        size,
        sha256: format!("{:x}", hash.finalize()),
        esp_id,
        detected_chip,
        detected_confidence,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_same_size_rebuild_and_image_header() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("image.bin");
        let mut data = vec![0; 65539];
        data[0] = 0xe9;
        data[1] = 3;
        data[12] = 9;
        std::fs::write(&path, &data).unwrap();
        let image = inspect_firmware(&path).unwrap();
        assert_eq!(image.esp_id, Some(9));
        assert_eq!(image.detected_chip.as_deref(), Some("esp32s3"));
        assert_eq!(
            image.detected_confidence,
            Some(FirmwareDetectionConfidence::High)
        );
        assert_eq!(image.size, 65539);
        data[65538] = 1;
        std::fs::write(&path, &data).unwrap();
        assert_ne!(inspect_firmware(&path).unwrap().sha256, image.sha256);
        std::fs::write(&path, []).unwrap();
        let empty = inspect_firmware(&path).unwrap();
        assert_eq!(empty.size, 0);
        assert!(empty.esp_id.is_none());
        assert!(empty.detected_chip.is_none());
    }

    #[test]
    fn detects_jieli_sdfile_container_wl82_and_wl83() {
        let dir = tempfile::tempdir().unwrap();
        for (pid, chip_byte, expected) in [
            (b"AC791N_STORY".as_slice(), 0x10u8, "jieli-wl82"),
            (b"AC792N_STORY".as_slice(), 0x1Bu8, "jieli-wl83"),
        ] {
            let mut img = vec![0xFFu8; 0x200];
            // FLASH_HEAD_V2 two-pass encoding
            let mut fh = [0xFFu8; 32];
            fh[4..8].copy_from_slice(b"0.01");
            fh[16..16 + pid.len()].copy_from_slice(pid);
            jl_enc_cipher(&mut fh, 0xFFFF);
            fh[2] = 0x20;
            fh[3] = 0x80;
            fh[12] = chip_byte;
            let fh_crc = crc16_ccitt_init(&fh[2..], 0);
            fh[0..2].copy_from_slice(&fh_crc.to_le_bytes());
            jl_enc_cipher(&mut fh, 0xFFFF);
            img[0..32].copy_from_slice(&fh);

            // Root entry 0: uboot.boot
            let mut ent = [0xFFu8; 32];
            ent[4..8].copy_from_slice(&0x100u32.to_le_bytes());
            ent[8..12].copy_from_slice(&0x80u32.to_le_bytes());
            ent[16..27].copy_from_slice(b"uboot.boot\0");
            let ent_crc = crc16_ccitt_init(&ent[2..], 0);
            ent[0..2].copy_from_slice(&ent_crc.to_le_bytes());
            jl_enc_cipher(&mut ent, 0xFFFF);
            img[0x20..0x40].copy_from_slice(&ent);

            let path = dir.path().join(format!("{expected}.bin"));
            std::fs::write(&path, &img).unwrap();
            let info = inspect_firmware(&path).unwrap();
            assert_eq!(info.detected_chip.as_deref(), Some(expected));
            assert_eq!(
                info.detected_confidence,
                Some(FirmwareDetectionConfidence::High)
            );
        }
    }

    #[test]
    fn detects_medium_confidence_chip_from_filename_and_ignores_ambiguous() {
        assert_eq!(
            detect_chip_from_filename(Path::new("demo_T5AI_QIO_1.0.0.bin")),
            Some("t5ai")
        );
        assert_eq!(
            detect_chip_from_filename(Path::new("my_T3-U_app.bin")),
            Some("t3")
        );
        assert_eq!(
            detect_chip_from_filename(Path::new("CB3S_flash_all.bin")),
            Some("bk7231n")
        );
        assert_eq!(
            detect_chip_from_filename(Path::new("ESP32-S3_factory.bin")),
            Some("esp32s3")
        );
        assert_eq!(detect_chip_from_filename(Path::new("firmware.bin")), None);
        // Conflicting chip hints in one filename must return None.
        assert_eq!(
            detect_chip_from_filename(Path::new("t3_vs_esp32s3_test.bin")),
            None
        );
    }
}
