//! Model definitions, using the platform's canonical flash geometry facts.
use super::error;
use crate::error::FlashError;

#[derive(Clone, Copy)]
pub(super) struct Region {
    pub name: &'static str,
    pub base: u32,
    pub size: u32,
    pub erase: u32,
    pub program: u32,
    // ROM DFU erase of CNVM does not leave 0xff; it must be fully programmed.
    pub dfu_skip_erased_ff: bool,
}

impl Region {
    pub fn contains(self, base: u32, size: u32) -> bool {
        size > 0
            && base >= self.base
            && base
                .checked_add(size)
                .is_some_and(|end| end <= self.base + self.size)
    }
}

pub(super) struct ChipDef {
    pub name: &'static str,
    pub regions: &'static [Region],
    pub repair_source: Option<(u32, u32)>,
}

const EIW_REGIONS: &[Region] = &[
    Region {
        name: "CNVM",
        base: 0x08000000,
        size: 0x200000,
        erase: 0x10000,
        program: 32,
        dfu_skip_erased_ff: false,
    },
    Region {
        name: "ECNVM",
        base: 0x08200000,
        size: 0x780000,
        erase: 0x1000,
        program: 8,
        dfu_skip_erased_ff: true,
    },
];

// Add model definitions here after checking their platform registry and download capabilities.
const CHIPS: &[ChipDef] = &[ChipDef {
    name: "GD32H77EIW",
    regions: EIW_REGIONS,
    repair_source: Some((0x08700000, 0x20000)),
}];

pub(super) fn lookup(name: &str) -> Result<&'static ChipDef, FlashError> {
    CHIPS
        .iter()
        .find(|chip| chip.name == name)
        .ok_or_else(|| error(format!("unsupported chip model {name}")))
}

impl ChipDef {
    pub fn region(&self, name: &str) -> Result<Region, FlashError> {
        self.regions
            .iter()
            .find(|region| region.name == name)
            .copied()
            .ok_or_else(|| {
                error(format!(
                    "{} does not support mapped {name} flashing",
                    self.name
                ))
            })
    }
}
