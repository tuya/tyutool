use super::error;
use crate::error::FlashError;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, fs::File, io::Read, path::Path};

const LAYOUT: &str = "dc861a3e31c4c9b99d83e7ab4b6749705db0a1b16a51c134189528bb11cfd9d1";
const MAX_MEMBER: u64 = 64 * 1024 * 1024;

pub(super) struct Image {
    pub address: u32,
    pub erase: usize,
    pub data: Vec<u8>,
}

fn digest(data: &[u8]) -> String {
    format!("{:x}", Sha256::digest(data))
}

fn require(condition: bool, message: &str) -> Result<(), FlashError> {
    if condition {
        Ok(())
    } else {
        Err(error(message))
    }
}

pub(super) fn load(path: &Path) -> Result<Vec<Image>, FlashError> {
    let file = File::open(path)?;
    require(
        file.metadata()?.len() <= 128 * 1024 * 1024,
        "package exceeds 128 MiB",
    )?;
    let mut archive = zip::ZipArchive::new(file).map_err(error)?;
    require(
        archive.len() == 6,
        "expected a QIO v2 CNVM+ECNVM factory package",
    )?;
    let mut files = BTreeMap::new();
    for index in 0..archive.len() {
        let mut member = archive.by_index(index).map_err(error)?;
        require(
            member.size() <= MAX_MEMBER && !member.is_dir(),
            "invalid package member size",
        )?;
        let name = member.name().map_err(error)?.into_owned();
        let mut data = Vec::new();
        member
            .by_ref()
            .take(MAX_MEMBER + 1)
            .read_to_end(&mut data)?;
        require(
            data.len() as u64 <= MAX_MEMBER,
            "expanded package member exceeds limit",
        )?;
        require(
            files.insert(name, data).is_none(),
            "duplicate package member",
        )?;
    }
    let get = |name: &str| {
        files
            .get(name)
            .ok_or_else(|| error(format!("missing {name}")))
    };
    let manifest: Value = serde_json::from_slice(get("manifest.json")?).map_err(error)?;
    require(
        manifest["format"] == "tuyaopen-gd32h77x-flash-package" && manifest["schema_version"] == 2,
        "unsupported package format",
    )?;
    require(
        manifest["build"]["board"] == "GD32H77EI_DESK_BUDDY"
            && manifest["build"]["canonicalTarget"] == "GD32H77EIW",
        "package requires a verified GD32H77EIW Desk Buddy board",
    )?;
    let hashes = manifest["files"]
        .as_object()
        .ok_or_else(|| error("missing file digests"))?;
    require(hashes.len() == 5, "unexpected package file table")?;
    require(
        files
            .keys()
            .filter(|name| name.as_str() != "manifest.json")
            .all(|name| hashes.contains_key(name)),
        "package member has no digest",
    )?;
    for (name, entry) in hashes {
        let bytes = get(name)?;
        require(
            entry["size_bytes"].as_u64() == Some(bytes.len() as u64)
                && entry["sha256"].as_str() == Some(digest(bytes).as_str()),
            "package file digest or length mismatch",
        )?;
    }
    let report: Value = serde_json::from_slice(get("artifacts/report.json")?).map_err(error)?;
    // Keep canonical ordering even when a frontend enables serde_json/preserve_order.
    let mut layout = report["layout"].clone();
    layout.sort_all_objects();
    let layout_bytes = serde_json::to_vec(&layout).map_err(error)?;
    require(
        layout_bytes.is_ascii() && digest(&layout_bytes) == LAYOUT,
        "unverified memory layout",
    )?;
    require(
        report["normalizedLayoutDigest"] == LAYOUT
            && manifest["build"]["normalizedLayoutDigest"] == LAYOUT,
        "layout digest mismatch",
    )?;
    require(
        report["board"] == "GD32H77EI_DESK_BUDDY" && report["chip"] == "GD32H77EIW",
        "build target mismatch",
    )?;
    require(
        manifest["external_payloads"]
            .as_array()
            .is_some_and(Vec::is_empty),
        "external NOR packages require a different backend",
    )?;
    require(
        manifest["mapped_payloads"]
            .as_array()
            .is_some_and(|p| p.len() == 1),
        "expected one ECNVM payload",
    )?;
    require(
        manifest["mapped_payloads"][0]["address"] == 0x08200000u32
            && manifest["factory_metadata"]["address"] == 0x081c0000u32,
        "payload address mismatch",
    )?;
    require(
        report["binSha256"].as_str() == Some(digest(get("artifacts/internal.bin")?).as_str()),
        "CNVM build digest mismatch",
    )?;
    let mut result = Vec::new();
    for (name, address, capacity, erase) in [
        ("payloads/ecnvm_code.bin", 0x08200000, 0x380000, 0x1000),
        ("artifacts/internal.bin", 0x08000000, 0xe0000, 0x10000),
        ("payloads/ota_metadata.bin", 0x081c0000, 0x20000, 0x10000),
    ] {
        let mut data = get(name)?.clone();
        require(
            !data.is_empty() && data.len() <= capacity,
            "payload exceeds its approved partition",
        )?;
        if name.ends_with("ota_metadata.bin") {
            require(data.len() == capacity, "incomplete factory metadata")?;
        }
        data.resize(data.len().div_ceil(erase) * erase, 0xff);
        result.push(Image {
            address,
            erase,
            data,
        });
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn fixture(corrupt: bool) -> tempfile::NamedTempFile {
        let layout: Value = serde_json::from_str(include_str!("fixtures/gd32h77eiw-layout.json"))
            .expect("layout fixture");
        let mut files = BTreeMap::from([
            ("artifacts/internal.bin", vec![0x42; 0x101]),
            ("artifacts/firmware.elf", vec![0x7f; 64]),
            ("payloads/ecnvm_code.bin", vec![0x24; 0x1001]),
            ("payloads/ota_metadata.bin", vec![0xff; 0x20000]),
        ]);
        let report = serde_json::json!({
            "layout": layout,
            "normalizedLayoutDigest": LAYOUT,
            "board": "GD32H77EI_DESK_BUDDY", "chip": "GD32H77EIW",
            "binSha256": digest(&files["artifacts/internal.bin"]),
        });
        files.insert(
            "artifacts/report.json",
            serde_json::to_vec(&report).expect("report JSON"),
        );
        let hashes: serde_json::Map<String, Value> = files
            .iter()
            .map(|(name, data)| {
                (
                    (*name).to_owned(),
                    serde_json::json!({ "size_bytes": data.len(), "sha256": digest(data) }),
                )
            })
            .collect();
        let manifest = serde_json::json!({
            "format": "tuyaopen-gd32h77x-flash-package", "schema_version": 2,
            "build": { "board": "GD32H77EI_DESK_BUDDY", "canonicalTarget": "GD32H77EIW", "normalizedLayoutDigest": LAYOUT },
            "files": hashes, "external_payloads": [],
            "mapped_payloads": [{"address": 0x08200000u32}],
            "factory_metadata": {"address": 0x081c0000u32},
        });
        files.insert(
            "manifest.json",
            serde_json::to_vec(&manifest).expect("manifest JSON"),
        );
        if corrupt {
            files.get_mut("payloads/ecnvm_code.bin").expect("payload")[0] ^= 1;
        }
        let file = tempfile::NamedTempFile::new().expect("temporary package");
        let mut writer = zip::ZipWriter::new(file.reopen().expect("reopen fixture"));
        for (name, data) in files {
            writer
                .start_file(name, zip::write::SimpleFileOptions::default())
                .expect("ZIP member");
            writer.write_all(&data).expect("ZIP data");
        }
        writer.finish().expect("finish ZIP");
        file
    }

    #[test]
    fn validates_layout_and_pads_each_region_with_its_own_geometry() {
        let file = fixture(false);
        let images = load(file.path()).expect("valid factory package");
        assert_eq!(
            images
                .iter()
                .map(|image| (image.address, image.data.len()))
                .collect::<Vec<_>>(),
            vec![
                (0x08200000, 0x2000),
                (0x08000000, 0x10000),
                (0x081c0000, 0x20000)
            ]
        );
        assert!(images[0].data[0x1001..].iter().all(|byte| *byte == 0xff));
    }

    #[test]
    fn rejects_corrupted_payload_before_usb_is_opened() {
        let file = fixture(true);
        assert!(load(file.path())
            .err()
            .expect("digest failure")
            .to_string()
            .contains("digest"));
    }

    #[test]
    fn raw_bin_is_rejected() {
        let file = tempfile::NamedTempFile::new().expect("temporary file");
        std::fs::write(file.path(), b"raw firmware").expect("write fixture");
        assert!(load(file.path()).is_err());
    }
}
