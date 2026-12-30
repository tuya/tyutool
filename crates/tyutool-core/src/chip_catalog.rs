//! Declarative single-source chip catalog shared between Rust core and the GUI.
//!
//! Run `cargo test -p tyutool-core --features ts-rs` to regenerate
//! `src/bindings/Chip*.ts` and `src/bindings/chipCatalog.ts`.

use serde::{Deserialize, Serialize};

/// High-level grouping family shown in the GUI chip picker.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts-rs", ts(export, export_to = "../../../src/bindings/"))]
#[serde(rename_all = "lowercase")]
pub enum ChipFamily {
    Tuya,
    Espressif,
    Jieli,
    Other,
}

/// Physical flashing transport used by a chip plugin.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts-rs", ts(export, export_to = "../../../src/bindings/"))]
#[serde(rename_all = "camelCase")]
pub enum ChipTransport {
    Uart,
    UsbMassStorage,
    UsbDfuOrSwd,
}

/// One predefined erase address range (`[start, end]` hex strings).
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
pub struct ErasePresetSpec {
    pub start: String,
    pub end: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label_key: Option<String>,
}

/// Predefined erase presets available for a chip.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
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
pub struct ChipErasePresets {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auth_info: Option<ErasePresetSpec>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub full_chip_no_rf: Option<ErasePresetSpec>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub full_chip: Option<ErasePresetSpec>,
}

/// Flash planning & validation rules derived from the chip architecture.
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
pub struct ChipCapabilities {
    /// Erase UI validates half-open `[start, end)` against 4 KiB alignment.
    pub erase_requires_4k_alignment: bool,
    /// Only one firmware segment can be flashed at a time (e.g. GD32VW553).
    pub single_segment_only: bool,
    /// Optional XIP base address subtracted when normalizing mapped addresses (e.g. `"0x08000000"`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub xip_base_addr: Option<String>,
    /// Start address must be 4 KiB sector-aligned (e.g. RTL8711DAF).
    pub sector_aligned_start: bool,
    /// Raw application binaries are wrapped into a full container before flashing (e.g. JieLi SDFILE).
    pub packaged_image: bool,
    /// Optional device-data boundary start when not already covered by `erase_presets.auth_info` (e.g. T1).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reserved_data_start: Option<String>,
    // Standalone flash dumps are independent of write verification and UART authorization.
    pub supports_flash_read: bool,
}

impl Default for ChipCapabilities {
    fn default() -> Self {
        Self {
            erase_requires_4k_alignment: true,
            single_segment_only: false,
            xip_base_addr: None,
            sector_aligned_start: false,
            packaged_image: false,
            reserved_data_start: None,
            supports_flash_read: true,
        }
    }
}

/// Complete declarative descriptor for one supported chip platform.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts-rs", ts(export, export_to = "../../../src/bindings/"))]
#[serde(rename_all = "camelCase")]
pub struct ChipDescriptor {
    /// Canonical lowercase UI identifier (sorted by ASCII in [`chip_catalog`]).
    pub id: String,
    /// Registry key in [`crate::registry::FlashPluginRegistry`].
    pub rust_plugin_id: String,
    /// Default display name for the chip.
    pub display_name: String,
    pub family: ChipFamily,
    /// Underlying SoC / silicon model name shown as secondary metadata and searchable.
    pub silicon: String,
    /// Legacy IDs and shorthand search aliases.
    pub aliases: Vec<String>,
    /// Common module silkscreen part numbers built on this chip (e.g. `T3-U`, `CB3S`, `T5-E1`).
    pub modules: Vec<String>,
    pub transport: ChipTransport,
    /// Nominal total flash capacity as a `0x`-prefixed hex string.
    pub flash_size: String,
    pub default_baud_rate: u32,
    pub default_auth_baud_rate: u32,
    pub default_log_baud_rate: u32,
    pub erase_presets: ChipErasePresets,
    pub capabilities: ChipCapabilities,
}

fn preset(start: &str, end: &str) -> ErasePresetSpec {
    ErasePresetSpec {
        start: start.to_string(),
        end: end.to_string(),
        label_key: None,
    }
}

fn preset_labeled(start: &str, end: &str, label_key: &str) -> ErasePresetSpec {
    ErasePresetSpec {
        start: start.to_string(),
        end: end.to_string(),
        label_key: Some(label_key.to_string()),
    }
}

fn vec_str(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| (*s).to_string()).collect()
}

/// Returns the canonical ASCII-sorted list of all supported chip descriptors.
pub fn chip_catalog() -> Vec<ChipDescriptor> {
    let mut catalog = vec![
        ChipDescriptor {
            id: "bk7231n".into(),
            rust_plugin_id: "BK7231N".into(),
            display_name: "BK7231N".into(),
            family: ChipFamily::Other,
            silicon: "BK7231N".into(),
            aliases: vec_str(&["beken", "bk7231"]),
            modules: vec_str(&["CB3S", "CB2S", "CBU", "CB3L", "CB2L", "WB3S"]),
            transport: ChipTransport::Uart,
            flash_size: "0x00200000".into(),
            default_baud_rate: 921_600,
            default_auth_baud_rate: 115_200,
            default_log_baud_rate: 115_200,
            erase_presets: ChipErasePresets {
                auth_info: Some(preset("0x001EE000", "0x001FFFFF")),
                full_chip_no_rf: Some(preset("0x00000000", "0x001EDFFF")),
                full_chip: None,
            },
            capabilities: ChipCapabilities::default(),
        },
        ChipDescriptor {
            id: "esp32".into(),
            rust_plugin_id: "ESP32".into(),
            display_name: "ESP32".into(),
            family: ChipFamily::Espressif,
            silicon: "ESP32".into(),
            aliases: vec_str(&["espressif"]),
            modules: vec_str(&["ESP-WROOM-32", "ESP32-WROOM-32E"]),
            transport: ChipTransport::Uart,
            flash_size: "0x00400000".into(),
            default_baud_rate: 460_800,
            default_auth_baud_rate: 115_200,
            default_log_baud_rate: 115_200,
            erase_presets: ChipErasePresets {
                full_chip: Some(preset("0x00000000", "0x003FFFFF")),
                ..Default::default()
            },
            capabilities: ChipCapabilities::default(),
        },
        ChipDescriptor {
            id: "esp32c3".into(),
            rust_plugin_id: "ESP32C3".into(),
            display_name: "ESP32-C3".into(),
            family: ChipFamily::Espressif,
            silicon: "ESP32-C3".into(),
            aliases: vec_str(&["esp32-c3", "c3", "espressif"]),
            modules: vec_str(&["ESP32-C3-WROOM", "ESP32-C3-MINI"]),
            transport: ChipTransport::Uart,
            flash_size: "0x00400000".into(),
            default_baud_rate: 460_800,
            default_auth_baud_rate: 115_200,
            default_log_baud_rate: 115_200,
            erase_presets: ChipErasePresets {
                full_chip: Some(preset("0x00000000", "0x003FFFFF")),
                ..Default::default()
            },
            capabilities: ChipCapabilities::default(),
        },
        ChipDescriptor {
            id: "esp32c6".into(),
            rust_plugin_id: "ESP32C6".into(),
            display_name: "ESP32-C6".into(),
            family: ChipFamily::Espressif,
            silicon: "ESP32-C6".into(),
            aliases: vec_str(&["esp32-c6", "c6", "espressif"]),
            modules: vec_str(&["ESP32-C6-WROOM", "ESP32-C6-MINI"]),
            transport: ChipTransport::Uart,
            flash_size: "0x00800000".into(),
            default_baud_rate: 460_800,
            default_auth_baud_rate: 115_200,
            default_log_baud_rate: 115_200,
            erase_presets: ChipErasePresets {
                full_chip: Some(preset("0x00000000", "0x007FFFFF")),
                ..Default::default()
            },
            capabilities: ChipCapabilities::default(),
        },
        ChipDescriptor {
            id: "esp32p4".into(),
            rust_plugin_id: "ESP32P4".into(),
            display_name: "ESP32-P4".into(),
            family: ChipFamily::Espressif,
            silicon: "ESP32-P4".into(),
            aliases: vec_str(&["esp32-p4", "p4", "espressif"]),
            modules: vec_str(&["ESP32-P4-NANO", "ESP32-P4-FUNCTION-EV"]),
            transport: ChipTransport::Uart,
            flash_size: "0x01000000".into(),
            default_baud_rate: 460_800,
            default_auth_baud_rate: 115_200,
            default_log_baud_rate: 115_200,
            erase_presets: ChipErasePresets {
                full_chip: Some(preset("0x00000000", "0x00FFFFFF")),
                ..Default::default()
            },
            capabilities: ChipCapabilities::default(),
        },
        ChipDescriptor {
            id: "esp32s3".into(),
            rust_plugin_id: "ESP32S3".into(),
            display_name: "ESP32-S3".into(),
            family: ChipFamily::Espressif,
            silicon: "ESP32-S3".into(),
            aliases: vec_str(&["esp32-s3", "s3", "espressif"]),
            modules: vec_str(&["ESP32-S3-WROOM", "ESP32-S3-MINI"]),
            transport: ChipTransport::Uart,
            flash_size: "0x01000000".into(),
            default_baud_rate: 460_800,
            default_auth_baud_rate: 115_200,
            default_log_baud_rate: 115_200,
            erase_presets: ChipErasePresets {
                full_chip: Some(preset("0x00000000", "0x00FFFFFF")),
                ..Default::default()
            },
            capabilities: ChipCapabilities::default(),
        },
        ChipDescriptor {
            id: "gd32h77x".into(),
            rust_plugin_id: "GD32H77X".into(),
            display_name: "GD32H77X".into(),
            family: ChipFamily::Other,
            silicon: "GD32H77X".into(),
            aliases: vec_str(&["gd32", "gigadevice", "qio"]),
            modules: vec![],
            transport: ChipTransport::UsbDfuOrSwd,
            flash_size: "0x00980000".into(),
            default_baud_rate: 115_200,
            default_auth_baud_rate: 115_200,
            default_log_baud_rate: 115_200,
            erase_presets: ChipErasePresets::default(),
            capabilities: ChipCapabilities {
                supports_flash_read: false,
                single_segment_only: true,
                packaged_image: true,
                ..ChipCapabilities::default()
            },
        },
        ChipDescriptor {
            id: "gd32vw553".into(),
            rust_plugin_id: "GD32VW553".into(),
            display_name: "GD32VW553".into(),
            family: ChipFamily::Other,
            silicon: "GD32VW553".into(),
            aliases: vec_str(&["gd32", "gigadevice"]),
            modules: vec_str(&["GD32VW553HMQ7"]),
            transport: ChipTransport::Uart,
            flash_size: "0x00400000".into(),
            default_baud_rate: 2_000_000,
            default_auth_baud_rate: 115_200,
            default_log_baud_rate: 115_200,
            erase_presets: ChipErasePresets {
                full_chip: Some(preset("0x00000000", "0x00400000")),
                ..Default::default()
            },
            capabilities: ChipCapabilities {
                supports_flash_read: false,
                single_segment_only: true,
                xip_base_addr: Some("0x08000000".into()),
                ..ChipCapabilities::default()
            },
        },
        ChipDescriptor {
            id: "jieli-wl82".into(),
            rust_plugin_id: "JIELI-WL82".into(),
            display_name: "JieLi WL82 (USB)".into(),
            family: ChipFamily::Jieli,
            silicon: "AC791N".into(),
            aliases: vec_str(&["jieli", "wl82", "ac791", "ac791n", "791"]),
            modules: vec_str(&["AC7911B", "AC7916A"]),
            transport: ChipTransport::UsbMassStorage,
            flash_size: "0x00800000".into(),
            default_baud_rate: 921_600,
            default_auth_baud_rate: 115_200,
            default_log_baud_rate: 115_200,
            erase_presets: ChipErasePresets {
                full_chip: Some(preset("0x00000000", "0x007FFFFF")),
                ..Default::default()
            },
            capabilities: ChipCapabilities {
                packaged_image: true,
                ..ChipCapabilities::default()
            },
        },
        ChipDescriptor {
            id: "jieli-wl83".into(),
            rust_plugin_id: "JIELI-WL83".into(),
            display_name: "JieLi WL83 (USB)".into(),
            family: ChipFamily::Jieli,
            silicon: "AC792N".into(),
            aliases: vec_str(&["wl83", "ac792", "ac792n", "792"]),
            modules: vec_str(&["AC7925B", "AC7926A"]),
            transport: ChipTransport::UsbMassStorage,
            flash_size: "0x00800000".into(),
            default_baud_rate: 921_600,
            default_auth_baud_rate: 115_200,
            default_log_baud_rate: 115_200,
            erase_presets: ChipErasePresets {
                full_chip: Some(preset("0x00000000", "0x007FFFFF")),
                ..Default::default()
            },
            capabilities: ChipCapabilities {
                packaged_image: true,
                ..ChipCapabilities::default()
            },
        },
        ChipDescriptor {
            id: "ln882h".into(),
            rust_plugin_id: "LN882H".into(),
            display_name: "LN882H".into(),
            family: ChipFamily::Other,
            silicon: "LN882H".into(),
            aliases: vec_str(&["ln882", "lightning"]),
            modules: vec_str(&["LN882HKI"]),
            transport: ChipTransport::Uart,
            flash_size: "0x00200000".into(),
            default_baud_rate: 115_200,
            default_auth_baud_rate: 115_200,
            default_log_baud_rate: 115_200,
            erase_presets: ChipErasePresets {
                full_chip: Some(preset("0x00000000", "0x00200000")),
                ..Default::default()
            },
            capabilities: ChipCapabilities::default(),
        },
        ChipDescriptor {
            id: "rtl8711daf".into(),
            rust_plugin_id: "RTL8711DAF".into(),
            display_name: "RTL8711DAF".into(),
            family: ChipFamily::Other,
            silicon: "RTL8711DAF".into(),
            aliases: vec_str(&["rtl8711", "realtek", "ameba"]),
            modules: vec_str(&["WBR3", "WBR2", "WBRU"]),
            transport: ChipTransport::Uart,
            flash_size: "0x00400000".into(),
            default_baud_rate: 1_500_000,
            default_auth_baud_rate: 115_200,
            default_log_baud_rate: 1_500_000,
            erase_presets: ChipErasePresets {
                full_chip: Some(preset("0x00000000", "0x00400000")),
                ..Default::default()
            },
            capabilities: ChipCapabilities {
                xip_base_addr: Some("0x08000000".into()),
                sector_aligned_start: true,
                ..ChipCapabilities::default()
            },
        },
        ChipDescriptor {
            id: "t1".into(),
            rust_plugin_id: "T1".into(),
            display_name: "T1".into(),
            family: ChipFamily::Tuya,
            silicon: "BK7238".into(),
            aliases: vec_str(&["bk7238", "tuya"]),
            modules: vec_str(&["T1-U", "T1-U-HL", "T1-2S", "T1-3S"]),
            transport: ChipTransport::Uart,
            flash_size: "0x00200000".into(),
            default_baud_rate: 921_600,
            default_auth_baud_rate: 115_200,
            default_log_baud_rate: 115_200,
            erase_presets: ChipErasePresets {
                full_chip_no_rf: Some(preset_labeled(
                    "0x00000000",
                    "0x001D8000",
                    "flash.eraseFirmwarePreserveDeviceData",
                )),
                ..Default::default()
            },
            capabilities: ChipCapabilities {
                reserved_data_start: Some("0x001D8000".into()),
                ..ChipCapabilities::default()
            },
        },
        ChipDescriptor {
            id: "t2".into(),
            rust_plugin_id: "T2".into(),
            display_name: "T2".into(),
            family: ChipFamily::Tuya,
            silicon: "BK7231N".into(),
            aliases: vec_str(&["tuya"]),
            modules: vec_str(&["T2-U", "T2-U-IPEX"]),
            transport: ChipTransport::Uart,
            flash_size: "0x00200000".into(),
            default_baud_rate: 921_600,
            default_auth_baud_rate: 115_200,
            default_log_baud_rate: 115_200,
            erase_presets: ChipErasePresets {
                auth_info: Some(preset("0x001EE000", "0x001FFFFF")),
                full_chip_no_rf: Some(preset("0x00000000", "0x001EDFFF")),
                full_chip: None,
            },
            capabilities: ChipCapabilities::default(),
        },
        ChipDescriptor {
            id: "t3".into(),
            rust_plugin_id: "T3".into(),
            display_name: "T3".into(),
            family: ChipFamily::Tuya,
            silicon: "BK7236".into(),
            aliases: vec_str(&["bk7236", "tuya"]),
            modules: vec_str(&["T3-U", "T3-E2", "T3-2S", "T3-3S"]),
            transport: ChipTransport::Uart,
            flash_size: "0x00400000".into(),
            default_baud_rate: 921_600,
            default_auth_baud_rate: 115_200,
            default_log_baud_rate: 460_800,
            erase_presets: ChipErasePresets {
                auth_info: Some(preset("0x003C9000", "0x003FDFFF")),
                full_chip_no_rf: Some(preset("0x00000000", "0x003FDFFF")),
                full_chip: None,
            },
            capabilities: ChipCapabilities::default(),
        },
        ChipDescriptor {
            id: "t5ai".into(),
            rust_plugin_id: "T5AI".into(),
            display_name: "T5AI".into(),
            family: ChipFamily::Tuya,
            silicon: "BK7258".into(),
            aliases: vec_str(&["t5", "bk7258", "tuya"]),
            modules: vec_str(&["T5-E1", "T5-E2", "T5-E3"]),
            transport: ChipTransport::Uart,
            flash_size: "0x00800000".into(),
            default_baud_rate: 921_600,
            default_auth_baud_rate: 115_200,
            default_log_baud_rate: 460_800,
            erase_presets: ChipErasePresets {
                auth_info: Some(preset("0x007CD000", "0x007FDFFF")),
                full_chip_no_rf: Some(preset("0x00000000", "0x007FDFFF")),
                full_chip: None,
            },
            capabilities: ChipCapabilities::default(),
        },
        ChipDescriptor {
            id: "t9".into(),
            rust_plugin_id: "T9".into(),
            display_name: "T9".into(),
            family: ChipFamily::Tuya,
            silicon: "T9".into(),
            aliases: vec_str(&["tuya"]),
            modules: vec_str(&["T9-E1"]),
            transport: ChipTransport::Uart,
            flash_size: "0x00800000".into(),
            default_baud_rate: 921_600,
            default_auth_baud_rate: 115_200,
            default_log_baud_rate: 460_800,
            erase_presets: ChipErasePresets {
                auth_info: Some(preset("0x007E4000", "0x007FDFFF")),
                full_chip_no_rf: Some(preset("0x00000000", "0x007FDFFF")),
                full_chip: None,
            },
            capabilities: ChipCapabilities::default(),
        },
    ];
    catalog.sort_by(|a, b| a.id.cmp(&b.id));
    catalog
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry::FlashPluginRegistry;
    use std::collections::HashSet;

    #[test]
    fn catalog_ids_are_unique_ascii_sorted_and_registered() {
        let catalog = chip_catalog();
        let registry = FlashPluginRegistry::new();
        let mut seen = HashSet::new();
        let ids: Vec<&str> = catalog.iter().map(|c| c.id.as_str()).collect();
        let mut sorted = ids.clone();
        sorted.sort();
        assert_eq!(ids, sorted, "catalog must stay ASCII-sorted by id");
        for chip in &catalog {
            assert!(
                seen.insert(chip.id.as_str()),
                "duplicate chip id {}",
                chip.id
            );
            assert!(
                registry.get(&chip.rust_plugin_id).is_ok()
                    == (chip.id != "gd32h77x" || cfg!(feature = "gd32h77x")),
                "chip {} has unexpected plugin availability for {}",
                chip.id,
                chip.rust_plugin_id
            );
        }
    }

    #[cfg(feature = "ts-rs")]
    #[test]
    fn export_bindings_chip_catalog() {
        let json = serde_json::to_string_pretty(&chip_catalog()).expect("serialize chip catalog");
        let header = r#"// This file was generated by tyutool-core (`cargo test -p tyutool-core --features ts-rs`). Do not edit this file manually.
import type { ChipDescriptor } from "./ChipDescriptor";

export const CHIP_CATALOG: readonly ChipDescriptor[] = "#;
        use std::fmt::Write;
        let mut content = String::new();
        let _ = writeln!(content, "{header}{json};");
        let out_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../src/bindings/chipCatalog.ts");
        std::fs::write(&out_path, content).expect("write src/bindings/chipCatalog.ts");
    }
}
