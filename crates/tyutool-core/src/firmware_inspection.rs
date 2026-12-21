//! Read-only metadata for the desktop flash planner. Never expose file contents.
use sha2::{Digest, Sha256};
use std::io::{self, Read};
use std::path::Path;

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FirmwareInspection {
    size: u64,
    sha256: String,
    esp_id: Option<u16>,
}

pub fn inspect_firmware(path: &Path) -> io::Result<FirmwareInspection> {
    let mut file = std::fs::File::open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("expected a firmware file"));
    }
    let mut hash = Sha256::new();
    let mut buffer = [0; 65536];
    let mut header = [0; 24];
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
    Ok(FirmwareInspection {
        size,
        sha256: format!("{:x}", hash.finalize()),
        esp_id,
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
        assert_eq!(image.size, 65539);
        data[65538] = 1;
        std::fs::write(&path, &data).unwrap();
        assert_ne!(inspect_firmware(&path).unwrap().sha256, image.sha256);
        std::fs::write(&path, []).unwrap();
        let empty = inspect_firmware(&path).unwrap();
        assert_eq!(empty.size, 0);
        assert!(empty.esp_id.is_none());
    }
}
