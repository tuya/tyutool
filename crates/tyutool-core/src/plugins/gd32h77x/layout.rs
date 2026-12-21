//! Validate platform-generated layouts against model geometry and DFU capabilities.
use super::{
    chips::{self, ChipDef, Region},
    error,
};
use crate::error::FlashError;
use serde_json::Value;
use std::collections::BTreeMap;

pub(super) fn require(condition: bool, message: &str) -> Result<(), FlashError> {
    if condition {
        Ok(())
    } else {
        Err(error(message))
    }
}

pub(super) fn number(value: &Value) -> Result<u32, FlashError> {
    value
        .as_u64()
        .and_then(|n| u32::try_from(n).ok())
        .ok_or_else(|| error("layout requires a 32-bit non-negative integer"))
}

pub(super) fn text(value: &Value) -> Result<&str, FlashError> {
    value
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| error("layout requires a non-empty string"))
}

#[derive(Clone, Copy)]
pub(super) struct Range {
    pub address: u32,
    pub size: u32,
    pub erase: u32,
    pub region: &'static str,
}

impl Range {
    pub fn end(self) -> u32 {
        self.address + self.size
    }
    pub fn overlaps(self, other: Self) -> bool {
        self.address < other.end() && other.address < self.end()
    }
}

struct Partition {
    range: Range,
    role: String,
}

pub(super) struct Layout {
    pub chip: &'static ChipDef,
    pub factory: Range,
    pub repair: Option<Range>,
    partitions: BTreeMap<String, Partition>,
}

fn device_regions(
    chip: &ChipDef,
    layout: &Value,
) -> Result<BTreeMap<String, Option<Region>>, FlashError> {
    let devices: Vec<&Value> = match &layout["devices"] {
        Value::Array(entries) => entries.iter().collect(),
        Value::Object(entries) => entries.values().collect(),
        _ => return Err(error("missing layout device table")),
    };
    let mut regions = BTreeMap::new();
    for device in devices {
        let id = text(&device["id"])?.to_owned();
        if device["kind"] != "flash" || device["access"] != "mapped" {
            require(
                regions.insert(id, None).is_none(),
                "duplicate layout device",
            )?;
            continue;
        }
        let region = chip.region(text(&device["region"])?)?;
        require(
            number(&device["cpu_base"])? == region.base
                && number(&device["capacity_bytes"])? == region.size
                && number(&device["erase_bytes"])? == region.erase
                && number(&device["program_bytes"])? == region.program
                && device["part_number"] == chip.name
                && matches!(
                    device["backend_status"].as_str(),
                    Some("implemented" | "partial")
                ),
            "layout flash geometry differs from the selected chip definition",
        )?;
        require(
            regions.insert(id, Some(region)).is_none(),
            "duplicate layout device",
        )?;
    }
    Ok(regions)
}

fn mapped_partitions(
    layout: &Value,
    regions: &BTreeMap<String, Option<Region>>,
) -> Result<BTreeMap<String, Partition>, FlashError> {
    let entries = layout["partitions"]
        .as_object()
        .ok_or_else(|| error("missing partition table"))?;
    let mut partitions = BTreeMap::new();
    for (name, entry) in entries {
        let segments = entry["segments"]
            .as_array()
            .ok_or_else(|| error("missing partition segments"))?;
        // Indirect external memories are handled by other platform backends.
        let mapped =
            segments
                .iter()
                .try_fold(false, |mapped, segment| -> Result<bool, FlashError> {
                    let region = regions
                        .get(text(&segment["device"])?)
                        .ok_or_else(|| error("partition references an unknown device"))?;
                    Ok(mapped || region.is_some())
                })?;
        if !mapped {
            continue;
        }
        require(
            segments.len() == 1,
            "DFU requires one contiguous mapped segment per partition",
        )?;
        let segment = &segments[0];
        let region = regions
            .get(text(&segment["device"])?)
            .and_then(Option::as_ref)
            .ok_or_else(|| error("partition references an unknown mapped device"))?;
        let address = number(&entry["logical_base"])?;
        let size = number(&entry["size_bytes"])?;
        require(
            region.contains(address, size)
                && address.is_multiple_of(region.erase)
                && size.is_multiple_of(region.erase)
                && number(&entry["erase_bytes"])? == region.erase
                && number(&entry["program_bytes"])? == region.program
                && number(&segment["logical_offset_bytes"])? == 0
                && number(&segment["device_offset_bytes"])? == address - region.base
                && number(&segment["size_bytes"])? == size,
            "partition range or mapping differs from chip geometry",
        )?;
        partitions.insert(
            name.clone(),
            Partition {
                range: Range {
                    address,
                    size,
                    erase: region.erase,
                    region: region.name,
                },
                role: text(&entry["role"])?.to_owned(),
            },
        );
    }
    let mut ranges: Vec<Range> = partitions.values().map(|p| p.range).collect();
    ranges.sort_by_key(|range| range.address);
    require(
        ranges
            .windows(2)
            .all(|pair| pair[0].end() <= pair[1].address),
        "mapped partitions overlap",
    )?;
    Ok(partitions)
}

impl Layout {
    pub fn partitions_in(&self, start: u32, end: u32) -> Vec<(&str, Range)> {
        self.partitions
            .iter()
            .filter(|(_, p)| (start..end).contains(&p.range.address))
            .map(|(name, p)| (name.as_str(), p.range))
            .collect()
    }

    pub fn read(report: &Value) -> Result<Self, FlashError> {
        let layout = &report["layout"];
        let chip = chips::lookup(text(&layout["target_chip"])?)?;
        require(
            report["chip"] == chip.name,
            "report chip differs from layout target",
        )?;
        let regions = device_regions(chip, layout)?;
        let partitions = mapped_partitions(layout, &regions)?;
        let image = &layout["flash_image"];
        let start = number(&image["start_address"])?;
        let capacity = number(&image["capacity_bytes"])?;
        let cnvm = chip.region("CNVM")?;
        require(cnvm.contains(start, capacity), "factory image exceeds CNVM")?;
        let mut result = Self {
            chip,
            factory: Range {
                address: start,
                size: capacity,
                erase: cnvm.erase,
                region: cnvm.name,
            },
            repair: None,
            partitions,
        };
        require(
            number(&image["end_address"])? == result.factory.end(),
            "factory image end address mismatch",
        )?;
        let boot_name = text(&image["boot_partition"])?;
        let primary_name = text(&image["primary_partition"])?;
        let boot = result.partition(boot_name, "boot", "CNVM")?;
        let mut factory = vec![boot];
        if primary_name != boot_name {
            factory.push(result.partition(primary_name, "primary", "CNVM")?);
        }
        factory.sort_by_key(|range| range.address);
        require(
            factory[0].address == start
                && factory
                    .iter()
                    .map(|range| u64::from(range.size))
                    .sum::<u64>()
                    == u64::from(capacity)
                && factory
                    .last()
                    .is_some_and(|range| range.end() == result.factory.end())
                && factory
                    .windows(2)
                    .all(|pair| pair[0].end() == pair[1].address),
            "factory image must cover only contiguous boot and primary partitions",
        )?;
        result.repair = result.repair_plan(layout)?;
        Ok(result)
    }

    pub fn partition(&self, name: &str, role: &str, region: &str) -> Result<Range, FlashError> {
        let partition = self
            .partitions
            .get(name)
            .ok_or_else(|| error(format!("missing mapped partition {name}")))?;
        require(
            partition.role == role && partition.range.region == region,
            "payload partition role or memory region mismatch",
        )?;
        Ok(partition.range)
    }

    fn repair_plan(&self, layout: &Value) -> Result<Option<Range>, FlashError> {
        let Some((address, size)) = self.chip.repair_source else {
            require(
                layout["cnvm_repair_source"].is_null(),
                "chip definition has no hardware repair source",
            )?;
            return Ok(None);
        };
        let ecnvm = self.chip.region("ECNVM")?;
        let range = Range {
            address,
            size,
            erase: ecnvm.erase,
            region: ecnvm.name,
        };
        let overlapping: Vec<&Partition> = self
            .partitions
            .values()
            .filter(|p| p.range.overlaps(range))
            .collect();
        let source = &layout["cnvm_repair_source"];
        if source.is_null() {
            require(
                overlapping.is_empty(),
                "layout omits an overlapping hardware repair source",
            )?;
            return Ok(None);
        }
        require(
            number(&source["base"])? == address && number(&source["size"])? == size,
            "repair source differs from chip definition",
        )?;
        require(
            source["required_disabled"].as_bool() == Some(!overlapping.is_empty()),
            "repair source policy disagrees with partitions",
        )?;
        if overlapping.is_empty() {
            return Ok(None);
        }
        require(
            layout["cnvm_repair"] == "disabled",
            "overlapping repair source must be disabled by platform startup",
        )?;
        require(
            overlapping.iter().all(|p| {
                !matches!(
                    p.role.as_str(),
                    "kv" | "boot" | "primary" | "ota_metadata" | "ota_backup"
                )
            }),
            "repair source overlaps a protected partition",
        )?;
        Ok(Some(range))
    }
}
