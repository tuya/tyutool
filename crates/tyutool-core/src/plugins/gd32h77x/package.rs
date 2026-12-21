//! QIO container parsing and image preparation, independent of board partition addresses.
use super::{
    error,
    layout::{self, Layout, Range},
};
use crate::error::FlashError;
use layout::{number, require, text};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, fs::File, io::Read, path::Path};

const MAX_MEMBER: u64 = 64 * 1024 * 1024;
const MAX_PACKAGE: u64 = 128 * 1024 * 1024;

pub(super) struct Image {
    pub address: u32,
    pub erase: usize,
    pub data: Vec<u8>,
    pub capacity: u32,
}

pub(super) struct Plan {
    pub target: &'static str,
    pub repair: Option<Range>,
    pub images: Vec<Image>,
}

fn digest(data: &[u8]) -> String {
    format!("{:x}", Sha256::digest(data))
}

fn layout_digest(value: &Value) -> Result<String, FlashError> {
    let mut value = value.clone();
    value.sort_all_objects();
    let json = serde_json::to_string(&value).map_err(error)?;
    // Match the platform resolver's sorted, compact JSON with ensure_ascii=True.
    let mut ascii = String::new();
    for character in json.chars() {
        if character.is_ascii() {
            ascii.push(character);
        } else {
            for unit in character.encode_utf16(&mut [0; 2]) {
                ascii.push_str(&format!("\\u{unit:04x}"));
            }
        }
    }
    Ok(digest(ascii.as_bytes()))
}

fn read_package(file: impl Read + std::io::Seek) -> Result<BTreeMap<String, Vec<u8>>, FlashError> {
    let mut archive = zip::ZipArchive::new(file).map_err(error)?;
    require(
        (4..=6).contains(&archive.len()),
        "expected a QIO factory package",
    )?;
    let mut files = BTreeMap::new();
    let mut expanded = 0u64;
    for index in 0..archive.len() {
        let mut member = archive.by_index(index).map_err(error)?;
        expanded = expanded
            .checked_add(member.size())
            .ok_or_else(|| error("expanded package size overflows"))?;
        require(
            member.size() <= MAX_MEMBER && expanded <= MAX_PACKAGE && !member.is_dir(),
            "invalid package member size",
        )?;
        let name = member.name().map_err(error)?.into_owned();
        let mut data = Vec::new();
        member
            .by_ref()
            .take(MAX_MEMBER + 1)
            .read_to_end(&mut data)?;
        require(
            data.len() as u64 == member.size(),
            "expanded package member length mismatch",
        )?;
        require(
            files.insert(name, data).is_none(),
            "duplicate package member",
        )?;
    }
    Ok(files)
}

fn image(data: &[u8], range: Range, full_partition: bool) -> Result<Image, FlashError> {
    require(
        !data.is_empty() && data.len() <= range.size as usize,
        "payload exceeds its partition",
    )?;
    require(
        !full_partition || data.len() == range.size as usize,
        "incomplete factory metadata",
    )?;
    let mut data = data.to_vec();
    data.resize(
        data.len().div_ceil(range.erase as usize) * range.erase as usize,
        0xff,
    );
    Ok(Image {
        address: range.address,
        erase: range.erase as usize,
        data,
        capacity: range.size,
    })
}

fn payload_range(
    item: &Value,
    data: &[u8],
    layout: &Layout,
    role: &str,
    region: &str,
) -> Result<Range, FlashError> {
    let range = layout.partition(text(&item["partition"])?, role, region)?;
    require(
        item["role"] == role
            && number(&item["address"])? == range.address
            && number(&item["size_bytes"])? as usize == data.len()
            && item["sha256"].as_str() == Some(digest(data).as_str()),
        "payload differs from its partition or file digest",
    )?;
    Ok(range)
}

pub(super) fn load(path: &Path) -> Result<Plan, FlashError> {
    Ok(parse(open_package(path)?)?.0)
}

fn open_package(path: &Path) -> Result<File, FlashError> {
    let file = File::open(path)?;
    require(
        file.metadata()?.len() <= MAX_PACKAGE,
        "package exceeds 128 MiB",
    )?;
    Ok(file)
}

#[derive(Debug, serde::Serialize)]
pub struct QioPartition {
    pub name: String,
    pub address: u32,
    pub bytes: u32,
    pub erase_only: bool,
}

pub fn preview_qio(path: &Path, swd: bool) -> Result<Vec<QioPartition>, FlashError> {
    preview(open_package(path)?, swd)
}

pub fn preview_qio_bytes(data: &[u8], swd: bool) -> Result<Vec<QioPartition>, FlashError> {
    require(data.len() as u64 <= MAX_PACKAGE, "package exceeds 128 MiB")?;
    preview(std::io::Cursor::new(data), swd)
}

fn preview(file: impl Read + std::io::Seek, swd: bool) -> Result<Vec<QioPartition>, FlashError> {
    let (mut plan, layout) = parse(file)?;
    if swd {
        super::swd::prepare(&mut plan)?;
    }
    let mut rows = Vec::new();
    if let Some(source) = plan.repair {
        rows.push(QioPartition {
            name: String::new(),
            address: source.address,
            bytes: source.size,
            erase_only: true,
        });
    }
    for image in plan.images {
        let end = image.address + image.data.len() as u32;
        let mut parts = layout.partitions_in(image.address, end);
        parts.sort_by_key(|(_, range)| range.address);
        for (name, range) in parts {
            rows.push(QioPartition {
                name: name.to_owned(),
                address: range.address,
                bytes: range.end().min(end) - range.address,
                erase_only: false,
            });
        }
    }
    Ok(rows)
}

fn parse(file: impl Read + std::io::Seek) -> Result<(Plan, Layout), FlashError> {
    let files = read_package(file)?;
    let get = |name: &str| {
        files
            .get(name)
            .ok_or_else(|| error(format!("missing {name}")))
    };
    let manifest: Value = serde_json::from_slice(get("manifest.json")?).map_err(error)?;
    let schema = number(&manifest["schema_version"])?;
    require(
        manifest["format"] == "tuyaopen-gd32h77x-flash-package" && matches!(schema, 1 | 2),
        "unsupported package format",
    )?;
    let hashes = manifest["files"]
        .as_object()
        .ok_or_else(|| error("missing file digests"))?;
    require(
        files.len() == hashes.len() + 1
            && !hashes.contains_key("manifest.json")
            && files
                .keys()
                .filter(|name| name.as_str() != "manifest.json")
                .all(|name| hashes.contains_key(name)),
        "package member index mismatch",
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
    let layout = Layout::read(&report)?;
    let fingerprint = layout_digest(&report["layout"])?;
    require(
        report["normalizedLayoutDigest"] == fingerprint
            && manifest["build"]["normalizedLayoutDigest"] == fingerprint
            && manifest["layout"]["normalizedLayoutDigest"] == fingerprint,
        "layout digest mismatch",
    )?;
    for key in ["board", "chip", "sourceKind", "sourceDigest"] {
        text(&report[key])?;
        require(
            manifest["build"][key] == report[key],
            "package build identity differs from report",
        )?;
    }
    require(
        manifest["build"]["canonicalTarget"] == layout.chip.name
            && manifest["layout"]["sourceDigest"] == report["sourceDigest"],
        "package target or source digest mismatch",
    )?;
    require(
        manifest["external_payloads"]
            .as_array()
            .is_some_and(Vec::is_empty),
        "external NOR payloads require another backend",
    )?;
    let mut expected_artifacts = serde_json::json!({"report":"artifacts/report.json", "elf":"artifacts/firmware.elf", "internal_bin":"artifacts/internal.bin"});
    let mut images = Vec::new();
    require(
        report["ecnvmCodeEnabled"].as_bool() == Some(schema == 2),
        "package schema differs from build ECNVM mode",
    )?;
    if schema == 2 {
        expected_artifacts["ecnvm_code"] = "payloads/ecnvm_code.bin".into();
        let mapped = manifest["mapped_payloads"]
            .as_array()
            .ok_or_else(|| error("missing ECNVM payload table"))?;
        require(
            mapped.len() == 1,
            "QIO v2 requires one mapped ECNVM payload",
        )?;
        let item = &mapped[0];
        require(
            item["member"] == "payloads/ecnvm_code.bin" && item["region"] == "ECNVM",
            "invalid mapped payload member or region",
        )?;
        let data = get("payloads/ecnvm_code.bin")?;
        let range = payload_range(item, data, &layout, "data", "ECNVM")?;
        let reported = &report["mapped_payloads"][0];
        require(
            report["mapped_payloads"]
                .as_array()
                .is_some_and(|items| items.len() == 1)
                && reported["partition"] == item["partition"]
                && reported["address"] == item["address"]
                && reported["sha256"] == item["sha256"]
                && reported["size"] == item["size_bytes"]
                && reported["spans"] == item["segments"],
            "mapped payload differs from build report",
        )?;
        images.push(image(data, range, false)?);
    } else {
        require(
            report["layout"]["partitions"].get("ecnvm_code").is_none(),
            "layout requires an ECNVM code payload",
        )?;
        require(
            manifest
                .get("mapped_payloads")
                .is_none_or(|entries| entries.as_array().is_some_and(Vec::is_empty)),
            "QIO v1 cannot contain mapped payloads",
        )?;
    }
    let internal = get("artifacts/internal.bin")?;
    require(
        report["binSha256"].as_str() == Some(digest(internal).as_str())
            && number(&report["size"])? as usize == internal.len()
            && report["elfSha256"].as_str()
                == Some(digest(get("artifacts/firmware.elf")?).as_str()),
        "build artifact digest or size mismatch",
    )?;
    images.push(image(internal, layout.factory, false)?);
    if let Some(metadata) = manifest.get("factory_metadata").filter(|v| !v.is_null()) {
        expected_artifacts["factory_metadata"] = "payloads/ota_metadata.bin".into();
        require(
            metadata["member"] == "payloads/ota_metadata.bin",
            "invalid factory metadata member",
        )?;
        let data = get("payloads/ota_metadata.bin")?;
        let range = payload_range(metadata, data, &layout, "ota_metadata", "CNVM")?;
        require(
            number(&metadata["erase_bytes"])? == range.erase
                && metadata["segments"]
                    == report["layout"]["partitions"][text(&metadata["partition"])?]["segments"],
            "metadata mapping mismatch",
        )?;
        images.push(image(data, range, true)?);
    }
    require(
        manifest["artifacts"] == expected_artifacts
            && hashes.len() == expected_artifacts.as_object().map_or(0, |map| map.len()),
        "package artifact mapping mismatch",
    )?;
    if let Some(repair) = layout.repair {
        require(
            images.iter().all(|image| {
                !repair.overlaps(Range {
                    address: image.address,
                    size: image.data.len() as u32,
                    erase: image.erase as u32,
                    region: "",
                })
            }),
            "payload overlaps hardware repair source",
        )?;
    }
    Ok((
        Plan {
            target: layout.chip.name,
            repair: layout.repair,
            images,
        },
        layout,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    struct Fixture {
        layout: Value,
        board: String,
        metadata: bool,
        mapped: bool,
        corrupt: bool,
    }

    impl Fixture {
        fn new() -> Self {
            Self {
                layout: serde_json::from_str(include_str!("fixtures/gd32h77eiw-layout.json"))
                    .expect("layout fixture"),
                board: "GD32H77EI_DESK_BUDDY".into(),
                metadata: true,
                mapped: true,
                corrupt: false,
            }
        }

        fn write(self) -> tempfile::NamedTempFile {
            let mut files = BTreeMap::from([
                ("artifacts/internal.bin", vec![0x42; 0x101]),
                ("artifacts/firmware.elf", vec![0x7f; 64]),
            ]);
            let mut artifacts = serde_json::json!({"report":"artifacts/report.json", "elf":"artifacts/firmware.elf", "internal_bin":"artifacts/internal.bin"});
            let mut mapped = Vec::new();
            let mut reported = Vec::new();
            if self.mapped {
                let data = vec![0x24; 0x1001];
                let address = self.layout["partitions"]["ecnvm_code"]["logical_base"]
                    .as_u64()
                    .expect("ECNVM address");
                let spans =
                    serde_json::json!([{"address":format!("0x{address:x}"),"size":data.len()}]);
                mapped.push(serde_json::json!({"partition":"ecnvm_code", "role":"data", "region":"ECNVM", "member":"payloads/ecnvm_code.bin", "address":address, "size_bytes":data.len(), "sha256":digest(&data), "segments":spans}));
                reported.push(serde_json::json!({"partition":"ecnvm_code", "region":"ECNVM", "address":address, "size":data.len(), "sha256":digest(&data), "spans":spans}));
                files.insert("payloads/ecnvm_code.bin", data);
                artifacts["ecnvm_code"] = "payloads/ecnvm_code.bin".into();
            }
            let metadata = if self.metadata {
                let partition = &self.layout["partitions"]["metadata"];
                let data =
                    vec![0xff; partition["size_bytes"].as_u64().expect("metadata size") as usize];
                let record = serde_json::json!({"partition":"metadata", "role":"ota_metadata", "member":"payloads/ota_metadata.bin", "address":partition["logical_base"], "size_bytes":data.len(), "sha256":digest(&data), "erase_bytes":partition["erase_bytes"], "segments":partition["segments"]});
                files.insert("payloads/ota_metadata.bin", data);
                artifacts["factory_metadata"] = "payloads/ota_metadata.bin".into();
                Some(record)
            } else {
                None
            };
            let fingerprint = layout_digest(&self.layout).expect("canonical layout digest");
            let source = "1".repeat(64);
            let build = serde_json::json!({"board":self.board, "chip":self.layout["target_chip"], "canonicalTarget":self.layout["target_chip"], "sourceKind":"board_override", "sourceDigest":source, "normalizedLayoutDigest":fingerprint});
            let report = serde_json::json!({"layout":self.layout, "board":self.board, "chip":build["chip"], "sourceKind":build["sourceKind"], "sourceDigest":source, "normalizedLayoutDigest":fingerprint, "binSha256":digest(&files["artifacts/internal.bin"]), "size":files["artifacts/internal.bin"].len(), "elfSha256":digest(&files["artifacts/firmware.elf"]), "mapped_payloads":reported, "ecnvmCodeEnabled":self.mapped});
            files.insert(
                "artifacts/report.json",
                serde_json::to_vec(&report).expect("report JSON"),
            );
            let hashes: serde_json::Map<String, Value> = files
                .iter()
                .map(|(name, data)| {
                    (
                        (*name).to_owned(),
                        serde_json::json!({"size_bytes":data.len(), "sha256":digest(data)}),
                    )
                })
                .collect();
            let mut manifest = serde_json::json!({"format":"tuyaopen-gd32h77x-flash-package", "schema_version":if self.mapped {2} else {1}, "build":build, "layout":{"sourceDigest":source, "normalizedLayoutDigest":fingerprint}, "files":hashes, "artifacts":artifacts, "external_payloads":[], "mapped_payloads":mapped});
            if let Some(metadata) = metadata {
                manifest["factory_metadata"] = metadata;
            }
            files.insert(
                "manifest.json",
                serde_json::to_vec(&manifest).expect("manifest JSON"),
            );
            if self.corrupt {
                files
                    .get_mut("artifacts/internal.bin")
                    .expect("internal payload")[0] ^= 1;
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
    }

    #[test]
    fn preview_uses_verified_partitions_and_backend_padding() {
        let file = Fixture::new().write();
        let rows = preview_qio(file.path(), false).expect("DFU preview");
        assert!(rows[0].erase_only);
        assert_eq!(rows[0].address, 0x08700000);
        assert_eq!(rows[1].name, "ecnvm_code");
        assert_eq!(rows[1].bytes, 0x2000);
        assert_eq!(rows[2].address, 0x08000000);
        assert_eq!(rows.last().expect("metadata").name, "metadata");
        let bytes = std::fs::read(file.path()).expect("fixture");
        let swd = preview_qio_bytes(&bytes, true).expect("SWD preview");
        assert_eq!(swd[1].bytes, 0x10000);
        assert!(preview_qio_bytes(b"invalid", false).is_err());
    }

    #[test]
    fn preserves_the_existing_firmware_write_plan() {
        let file = Fixture::new().write();
        let plan = load(file.path()).expect("valid factory package");
        assert_eq!(plan.target, "GD32H77EIW");
        assert_eq!(
            plan.images
                .iter()
                .map(|image| (image.address, image.data.len()))
                .collect::<Vec<_>>(),
            vec![
                (0x08200000, 0x2000),
                (0x08000000, 0x10000),
                (0x081c0000, 0x20000)
            ]
        );
        assert!(plan.images[0].data[0x1001..]
            .iter()
            .all(|byte| *byte == 0xff));
        assert_eq!(plan.repair.expect("repair source").address, 0x08700000);
    }

    #[test]
    fn canonical_digest_matches_platform_ascii_and_unicode_json() {
        assert_eq!(
            layout_digest(&Fixture::new().layout).expect("fixture digest"),
            "dc861a3e31c4c9b99d83e7ab4b6749705db0a1b16a51c134189528bb11cfd9d1"
        );
        assert_eq!(
            layout_digest(&serde_json::json!({"note":"板😀","number":1})).expect("unicode digest"),
            "1042301f3525ba1a5a9a2933076f1e410bd2ce552f3158c1e5267b52e0b9a27d"
        );
    }

    #[test]
    fn accepts_other_board_names_and_changed_partition_layouts() {
        let mut fixture = Fixture::new();
        fixture.board = "CUSTOM_H77EI_BOARD".into();
        // Relocate metadata and exchange the reserved partition to retain disjoint ranges.
        fixture.layout["partitions"]["metadata"]["logical_base"] = 0x081e0000u32.into();
        fixture.layout["partitions"]["metadata"]["segments"][0]["device_offset_bytes"] =
            0x1e0000u32.into();
        fixture.layout["partitions"]["cnvm_reserved"]["logical_base"] = 0x081c0000u32.into();
        fixture.layout["partitions"]["cnvm_reserved"]["segments"][0]["device_offset_bytes"] =
            0x1c0000u32.into();
        let plan = load(fixture.write().path()).expect("board override layout");
        assert_eq!(plan.images[2].address, 0x081e0000);
    }

    #[test]
    fn accepts_cnvm_only_and_packages_without_factory_metadata() {
        let mut fixture = Fixture::new();
        fixture.mapped = false;
        fixture.metadata = false;
        fixture.layout["partitions"]
            .as_object_mut()
            .expect("partitions")
            .remove("ecnvm_code");
        let plan = load(fixture.write().path()).expect("QIO v1 package");
        assert_eq!(plan.images.len(), 1);
        assert_eq!(plan.images[0].address, 0x08000000);
    }

    #[test]
    fn derives_repair_preparation_from_validated_layout_policy() {
        let mut unused = Fixture::new();
        unused.layout["partitions"]
            .as_object_mut()
            .expect("partitions")
            .remove("ecnvm_staging");
        unused.layout["cnvm_repair_source"]["required_disabled"] = false.into();
        unused.layout["cnvm_repair_source"]["overlaps"] = serde_json::json!([]);
        unused.layout["cnvm_repair"] = "enabled".into();
        assert!(load(unused.write().path())
            .expect("non-overlapping repair source")
            .repair
            .is_none());
        let mut forged = Fixture::new();
        forged.layout["cnvm_repair_source"]["base"] = 0x08900000u32.into();
        assert!(load(forged.write().path()).is_err());
    }

    #[test]
    fn rejects_unknown_models_and_forged_geometry() {
        let mut unknown = Fixture::new();
        unknown.layout["target_chip"] = "UNKNOWN_H77X".into();
        assert!(load(unknown.write().path()).is_err());
        let mut forged = Fixture::new();
        forged.layout["devices"][1]["capacity_bytes"] = 0x400000u32.into();
        assert!(load(forged.write().path()).is_err());
    }

    #[test]
    fn rejects_overlapping_or_protected_factory_partitions() {
        let mut overlap = Fixture::new();
        overlap.layout["partitions"]["staging"]["logical_base"] = 0x08010000u32.into();
        overlap.layout["partitions"]["staging"]["segments"][0]["device_offset_bytes"] =
            0x10000u32.into();
        assert!(load(overlap.write().path()).is_err());
        let mut protected = Fixture::new();
        protected.layout["partitions"]["primary"]["role"] = "kv".into();
        assert!(load(protected.write().path()).is_err());
        let mut unknown_device = Fixture::new();
        unknown_device.layout["partitions"]["tuya"]["segments"][0]["device"] =
            "missing-device".into();
        assert!(load(unknown_device.write().path()).is_err());
    }

    #[test]
    fn rejects_corruption_and_raw_binaries() {
        let mut fixture = Fixture::new();
        fixture.corrupt = true;
        assert!(load(fixture.write().path())
            .err()
            .expect("digest failure")
            .to_string()
            .contains("digest"));
        let file = tempfile::NamedTempFile::new().expect("temporary file");
        std::fs::write(file.path(), b"raw firmware").expect("write fixture");
        assert!(load(file.path()).is_err());
    }
}
