//! Pure-Rust JieLi `SDFILE` flash image builder and container detector.
//!
//! Converts raw JieLi application binaries (such as `*_QIO_*.bin` or `app.bin`)
//! into full flash images (`SDFILE_HEAD_V2` + directory entries + `uboot.boot` +
//! `isd_config.ini` + `app_area_head` + `app.bin`) without invoking vendor
//! `isd_download.exe`.

use super::crypto::{crc16_ccitt_init, extract_jlfv_entry, jl_enc_cipher, jl_sfc_cipher};
use crate::error::FlashError;
use crate::ram_loader::RamLoaderRef;

pub const WL82_ASSET: RamLoaderRef = RamLoaderRef {
    chip: "jieli_wl82",
    version: "1.0.0",
    size: 46_119,
    sha256: "c62898876dac8ae23e7a7b6551a73a49dc64305dde1dfa8a033980e00bcc4183",
};
pub const WL83_ASSET: RamLoaderRef = RamLoaderRef {
    chip: "jieli_wl83",
    version: "1.0.0",
    size: 60_637,
    sha256: "9930612c3e3fa399303900017a29fc63f50d93640411f45604052b2ff41d6e09",
};

const BUNDLE_MAGIC: &[u8; 4] = b"JLB1";
const BUNDLE_HEADER_LEN: usize = 16;

const SECTOR_SIZE: usize = 4096;
const DEFAULT_FLASH_SIZE: u32 = 8 * 1024 * 1024;
const DEFAULT_TUYAOPEN_ADDR: u32 = 0x0030_0000;
const DEFAULT_TUYAOPEN_LEN: u32 = 0x000D_1000;
const DEFAULT_BTIF_LEN: u32 = 0x0000_1000;
const DEFAULT_USER_LEN: u32 = 0x0000_1000;

/// Resolve a digest-pinned JieLi vendor asset via `crate::ram_loader` (or directly
/// from `assets/ram-loader/` during unit tests).
pub(crate) fn resolve_jieli_asset(asset: &RamLoaderRef) -> Result<Vec<u8>, FlashError> {
    #[cfg(test)]
    {
        Ok(crate::ram_loader::repo_asset_bytes(asset))
    }
    #[cfg(not(test))]
    {
        crate::ram_loader::resolve(asset, &|_| {})
    }
}

/// Target JieLi SoC family.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JieliChip {
    Wl82,
    Wl83,
}

pub(crate) struct JieliBundleSlices<'a> {
    pub loader: &'a [u8],
    pub uboot: &'a [u8],
    pub cfg_tool: &'a [u8],
}

pub struct JieliBundle {
    pub loader: Vec<u8>,
    pub uboot: Vec<u8>,
    pub cfg_tool: Vec<u8>,
}

/// Unpack a `JLB1` vendor bundle (`[4B magic 'JLB1'][u32 LE loader_len][u32 LE uboot_len][u32 LE cfg_tool_len] + payloads`).
pub(crate) fn parse_jieli_bundle(bundle: &[u8]) -> Result<JieliBundleSlices<'_>, FlashError> {
    if bundle.len() < BUNDLE_HEADER_LEN || &bundle[..4] != BUNDLE_MAGIC {
        return Err(FlashError::Plugin(
            "Invalid JieLi ram-loader bundle header".into(),
        ));
    }
    let loader_len = u32::from_le_bytes([bundle[4], bundle[5], bundle[6], bundle[7]]) as usize;
    let uboot_len = u32::from_le_bytes([bundle[8], bundle[9], bundle[10], bundle[11]]) as usize;
    let cfg_len = u32::from_le_bytes([bundle[12], bundle[13], bundle[14], bundle[15]]) as usize;

    let total_payload = loader_len
        .checked_add(uboot_len)
        .and_then(|n| n.checked_add(cfg_len))
        .and_then(|n| n.checked_add(BUNDLE_HEADER_LEN))
        .ok_or_else(|| FlashError::Plugin("JieLi bundle lengths overflow".into()))?;
    if bundle.len() != total_payload {
        return Err(FlashError::Plugin(format!(
            "JieLi bundle size mismatch: expected {} bytes, got {}",
            total_payload,
            bundle.len()
        )));
    }

    let s1 = BUNDLE_HEADER_LEN + loader_len;
    let s2 = s1 + uboot_len;
    Ok(JieliBundleSlices {
        loader: &bundle[BUNDLE_HEADER_LEN..s1],
        uboot: &bundle[s1..s2],
        cfg_tool: &bundle[s2..total_payload],
    })
}

impl JieliChip {
    pub fn from_hint(chip_id: &str, usb_product: &str) -> Self {
        let c = chip_id.to_ascii_lowercase();
        let p = usb_product.to_ascii_lowercase();
        if c.contains("83") || c.contains("792") || p.contains("83") || p.contains("792") {
            Self::Wl83
        } else {
            Self::Wl82
        }
    }

    pub fn loader_boot_addr(self) -> u32 {
        match self {
            Self::Wl82 => 0x01C0_2000,
            Self::Wl83 => 0x0010_3000,
        }
    }

    pub fn bundle_ref(self) -> &'static RamLoaderRef {
        match self {
            Self::Wl82 => &WL82_ASSET,
            Self::Wl83 => &WL83_ASSET,
        }
    }

    /// Resolve and unpack `(loader, uboot, cfg_tool)` from the chip's
    /// single digest-pinned `ram-loader` bundle.
    pub fn load_bundle(self) -> Result<JieliBundle, FlashError> {
        let raw = resolve_jieli_asset(self.bundle_ref())?;
        let parts = parse_jieli_bundle(&raw)?;
        let (loader, uboot) = match self {
            Self::Wl82 => (parts.loader.to_vec(), parts.uboot.to_vec()),
            Self::Wl83 => (
                extract_jlfv_entry(parts.loader, "data").to_vec(),
                extract_jlfv_entry(parts.uboot, "data").to_vec(),
            ),
        };
        Ok(JieliBundle {
            loader,
            uboot,
            cfg_tool: parts.cfg_tool.to_vec(),
        })
    }

    pub fn ram_loader_payload(self) -> Result<Vec<u8>, FlashError> {
        Ok(self.load_bundle()?.loader)
    }

    pub fn cfg_tool_payload(self) -> Result<Vec<u8>, FlashError> {
        Ok(self.load_bundle()?.cfg_tool)
    }

    pub fn pid(self) -> &'static [u8] {
        match self {
            Self::Wl82 => b"AC791N_STORY",
            Self::Wl83 => b"AC792N_STORY",
        }
    }

    pub fn app_entry_addr(self) -> u32 {
        match self {
            Self::Wl82 => 0x0200_0120,
            Self::Wl83 => 0x0800_0120,
        }
    }

    pub fn default_reboot_delay_ms(self) -> u32 {
        match self {
            Self::Wl82 => 500,
            Self::Wl83 => 50,
        }
    }

    pub fn default_flash_size(self) -> u32 {
        DEFAULT_FLASH_SIZE
    }
}

/// Detect whether `data` is already a packaged `SDFILE` flash image (`jl_isd.bin`)
/// rather than a raw application `app.bin`.
///
/// Validates both the root `uboot.boot` header and that all referenced
/// image payloads (`uboot.boot`, `isd_config.ini`, `app_dir_head`, and
/// `app.bin` when decryptable with the default key) lie within `data.len()`.
pub fn is_sdfile_flash_image(data: &[u8]) -> bool {
    if data.len() < 0x100 {
        return false;
    }

    let mut has_uboot = false;
    let mut app_dir_addr: Option<u32> = None;

    for idx in 0..7usize {
        let off = 0x20 + idx * 32;
        let mut ent = [0u8; 32];
        ent.copy_from_slice(&data[off..off + 32]);
        jl_enc_cipher(&mut ent, 0xFFFF);

        let stored_crc = u16::from_le_bytes([ent[0], ent[1]]);
        let calc_crc = crc16_ccitt_init(&ent[2..], 0);
        if stored_crc != calc_crc {
            if idx == 0 {
                return false;
            }
            break;
        }

        let addr = u32::from_le_bytes([ent[4], ent[5], ent[6], ent[7]]) as u64;
        let len = u32::from_le_bytes([ent[8], ent[9], ent[10], ent[11]]) as u64;
        let name = &ent[16..];

        if idx == 0 {
            if !name.starts_with(b"uboot.boot\0") {
                return false;
            }
            if addr.saturating_add(len) > data.len() as u64 {
                return false;
            }
            has_uboot = true;
        } else if name.starts_with(b"isd_config.ini\0") {
            if addr.saturating_add(len) > data.len() as u64 {
                return false;
            }
        } else if name.starts_with(b"app_dir_head\0") {
            if addr.saturating_add(0x100) > data.len() as u64 {
                return false;
            }
            app_dir_addr = Some(addr as u32);
        }
    }

    if !has_uboot {
        return false;
    }

    if let Some(dir_addr) = app_dir_addr {
        let dir_start = dir_addr as usize;
        let mut dir_buf = [0u8; 0x100];
        dir_buf.copy_from_slice(&data[dir_start..dir_start + 0x100]);
        jl_sfc_cipher(&mut dir_buf, 0, 0xFFFF, 32);
        let app_ent = &dir_buf[0x20..0x40];
        let stored_crc = u16::from_le_bytes([app_ent[0], app_ent[1]]);
        let calc_crc = crc16_ccitt_init(&app_ent[2..], 0);
        if stored_crc == calc_crc && app_ent[16..].starts_with(b"app.bin\0") {
            let rel_addr =
                u32::from_le_bytes([app_ent[4], app_ent[5], app_ent[6], app_ent[7]]) as u64;
            let app_len =
                u32::from_le_bytes([app_ent[8], app_ent[9], app_ent[10], app_ent[11]]) as u64;
            if (dir_addr as u64)
                .saturating_add(rel_addr)
                .saturating_add(app_len)
                > data.len() as u64
            {
                return false;
            }
        }
    }

    true
}

fn encode_sdfile_entry(
    hcrc: u16,
    addr: u32,
    len: u32,
    attr: u8,
    res: u8,
    idx: u16,
    name: &[u8],
) -> [u8; 32] {
    let mut ent = [0xFFu8; 32];
    ent[2..4].copy_from_slice(&hcrc.to_le_bytes());
    ent[4..8].copy_from_slice(&addr.to_le_bytes());
    ent[8..12].copy_from_slice(&len.to_le_bytes());
    ent[12] = attr;
    ent[13] = res;
    ent[14..16].copy_from_slice(&idx.to_le_bytes());

    let copy_len = name.len().min(15);
    ent[16..16 + copy_len].copy_from_slice(&name[..copy_len]);
    if copy_len < 16 {
        ent[16 + copy_len] = 0x00;
    }

    let crc = crc16_ccitt_init(&ent[2..], 0);
    ent[0..2].copy_from_slice(&crc.to_le_bytes());
    ent
}

fn encode_flash_head_v2(chip: JieliChip, reserved_start: u32) -> [u8; 32] {
    let pid = chip.pid();
    let mut buf = [0xFFu8; 32];
    buf[4..8].copy_from_slice(b"0.01");
    let plen = pid.len().min(16);
    buf[16..16 + plen].copy_from_slice(&pid[..plen]);
    if plen < 16 {
        buf[16 + plen] = 0xFF;
    }

    // Replicate JieLi's two-pass FLASH_HEAD_V2 encoding so [4..8] and [16..32] remain
    // ASCII while metadata bytes [2..4] and [8..16] and the CRC match BootROM expectations.
    jl_enc_cipher(&mut buf, 0xFFFF);
    buf[2] = 0x20;
    buf[3] = 0x80;
    buf[8..12].copy_from_slice(&reserved_start.to_le_bytes());
    buf[12] = match chip {
        JieliChip::Wl82 => 0x10,
        JieliChip::Wl83 => 0x1B,
    };
    buf[13] = (SECTOR_SIZE >> 8) as u8;
    buf[14] = 0xA4;
    buf[15] = 0xFF;
    let crc = crc16_ccitt_init(&buf[2..], 0);
    buf[0..2].copy_from_slice(&crc.to_le_bytes());
    jl_enc_cipher(&mut buf, 0xFFFF);
    buf
}

fn push_kv_str(dst: &mut Vec<u8>, key: &str, val: &str) {
    let vb = val.as_bytes();
    dst.push(vb.len() as u8);
    dst.extend_from_slice(key.as_bytes());
    dst.push(0);
    dst.extend_from_slice(vb);
}

fn push_kv_u32(dst: &mut Vec<u8>, key: &str, val: u32) {
    dst.push(4);
    dst.extend_from_slice(key.as_bytes());
    dst.push(0);
    dst.extend_from_slice(&val.to_le_bytes());
}

fn push_kv_4cc(dst: &mut Vec<u8>, key: &str, fourcc: &[u8; 4]) {
    dst.push(4);
    dst.extend_from_slice(key.as_bytes());
    dst.push(0);
    dst.extend_from_slice(fourcc);
}

fn build_isd_config_bin(chip: JieliChip) -> Vec<u8> {
    // 32-byte config header (len byte 0x20 + 31 header bytes) + u16 CRC16 + TLV entries.
    const CFG_HDR: [u8; 32] = [
        0x20, 0x34, 0x13, 0xD6, 0x59, 0x97, 0xFA, 0x2E, 0x6F, 0x41, 0x76, 0x89, 0x28, 0xF0, 0x1E,
        0xB8, 0x1C, 0x4B, 0xB5, 0x4A, 0xA8, 0x15, 0x52, 0x0A, 0x5A, 0xF9, 0x94, 0x57, 0x57, 0x0B,
        0x2E, 0x22,
    ];
    let mut out = Vec::with_capacity(900);
    out.extend_from_slice(&CFG_HDR);
    let hdr_crc = crc16_ccitt_init(&CFG_HDR, 0);
    out.extend_from_slice(&hdr_crc.to_le_bytes());

    match chip {
        JieliChip::Wl83 => {
            push_kv_str(&mut out, "SPI", "4_3_0_0");
            push_kv_str(&mut out, "SPI_IO_HD", "1_1_1_0_0_1");
            push_kv_u32(&mut out, "FLASH_QE_POS", 0);
            push_kv_str(&mut out, "FLASH_SPEC_QE_ID", "C220XX_9D70XX_1C7019");
            push_kv_u32(&mut out, "DVD_DCV_MODE", 0);
            push_kv_u32(&mut out, "DVDD_LEV", 0);
            push_kv_u32(&mut out, "DCVDD_LEV", 0);
            push_kv_u32(&mut out, "VDC14_MODE", 0);
            push_kv_u32(&mut out, "OSC_FREQ", 24_000_000);
            push_kv_u32(&mut out, "SYS_CLK", 192_000_000);
            push_kv_u32(&mut out, "LSB_CLK", 48_000_000);
            push_kv_u32(&mut out, "HSB_DIV", 2);
            push_kv_u32(&mut out, "SFC_CLK", 48_000_000);
            push_kv_4cc(&mut out, "UTTX", b"PD01");
            push_kv_u32(&mut out, "UTBD", 1_000_000);
            push_kv_u32(&mut out, "DB_VERIFY", 0);
            push_kv_u32(&mut out, "FREE_DCACHE_WAY", 0);
            push_kv_u32(&mut out, "LZ4_ENABLE", 0);
            push_kv_u32(&mut out, "ENABLE_SDRAM", 1);
            push_kv_u32(&mut out, "SDRAM_MODE", 1);
            push_kv_u32(&mut out, "SDRAM_CLK", 200_000_000);
            push_kv_u32(&mut out, "SDRAM_SIZE", 16 * 1024 * 1024);
            push_kv_u32(&mut out, "SDRAM_REFRESH_TIME", 32);
            push_kv_u32(&mut out, "SDRAM_REFRESH_CYCLES", 4096);
            push_kv_u32(&mut out, "SDRAM_IO_HD", 2);
            push_kv_u32(&mut out, "SDRAM_TRIM_ENABLE", 1);
            push_kv_u32(&mut out, "SDRAM_FULL_TEST", 0);
            push_kv_u32(&mut out, "SDRAM_COLUM", 1);
            push_kv_u32(&mut out, "SDRAM_CL", 3);
            push_kv_u32(&mut out, "SDRAM_TRFC", 70);
            push_kv_u32(&mut out, "SDRAM_TRP", 16);
            push_kv_u32(&mut out, "SDRAM_TRCD", 16);
            push_kv_u32(&mut out, "SDRAM_TRRD", 8);
            push_kv_u32(&mut out, "SDRAM_TWTR", 2);
            push_kv_u32(&mut out, "SDRAM_TRTW", 4);
            push_kv_u32(&mut out, "SDRAM_TWR", 15);
            push_kv_u32(&mut out, "SDRAM_TRC", 52);
            push_kv_u32(&mut out, "SDRAM_WLCNT", 0);
            push_kv_u32(&mut out, "SDRAM_RLCNT", 4);
            push_kv_u32(&mut out, "SDRAM_PHASE", 2);
            push_kv_u32(&mut out, "SDRAM_DQS_DLY_TRM", 5);
            push_kv_u32(&mut out, "SDRAM_UDQS_DLY_TRM", 0);
            push_kv_u32(&mut out, "SDRAM_LDQS_DLY_TRM", 0);
            push_kv_u32(&mut out, "SDRAM_D_DLY", 1);
            push_kv_u32(&mut out, "SDRAM_Q_DLY", 1);
            push_kv_u32(&mut out, "SDRAM_DQ_DLY_TRM", 0);
            push_kv_u32(&mut out, "SDRAM_DQ_DLY_INNER_TRM", 0);
        }
        JieliChip::Wl82 => {
            push_kv_str(&mut out, "SPI", "2_1_0_0");
            push_kv_4cc(&mut out, "OSC", b"OSC0");
            push_kv_u32(&mut out, "OSC_FREQ", 24_000_000);
            push_kv_u32(&mut out, "OSC_HC_EN", 0);
            push_kv_u32(&mut out, "OSC_1PIN_EN", 0);
            push_kv_u32(&mut out, "SYS_CLK", 320_000_000);
            push_kv_u32(&mut out, "HSB_DIV", 1);
            push_kv_u32(&mut out, "LSB_DIV", 2);
            push_kv_u32(&mut out, "UTBD", 1_000_000);
            push_kv_str(&mut out, "RESET", "PB01_08_0");
            push_kv_u32(&mut out, "UPDATE_JUMP", 0);
            push_kv_u32(&mut out, "VDDIO", 4);
            push_kv_u32(&mut out, "DVDD", 11);
            push_kv_u32(&mut out, "DCDC14", 3);
            push_kv_u32(&mut out, "ENABLE_SDRAM", 1);
            push_kv_u32(&mut out, "SDRAM_TEST_SIZE", 4096);
            push_kv_u32(&mut out, "SDRAM_CONFIG_VAL", 0);
            push_kv_u32(&mut out, "SDRAM_REFRESH_TIME", 32);
            push_kv_u32(&mut out, "SDRAM_REFRESH_CYCLES", 4096);
            push_kv_u32(&mut out, "SDRAM_MODE", 0);
            push_kv_u32(&mut out, "SDRAM_COLUM", 0);
            push_kv_u32(&mut out, "SDRAM_SIZE", 8 * 1024 * 1024);
            push_kv_u32(&mut out, "SDRAM_PLL3_EN", 0);
            push_kv_u32(&mut out, "SDRAM_PLL3_NOUSB_EN", 0);
            push_kv_u32(&mut out, "SDRAM_CL", 2);
            push_kv_u32(&mut out, "SDRAM_DQ_DLY_TRM", 4);
            push_kv_u32(&mut out, "SDRAM_WLCNT", 3);
            push_kv_u32(&mut out, "SDRAM_D_DLY", 1);
            push_kv_u32(&mut out, "SDRAM_RLCNT", 1);
            push_kv_u32(&mut out, "SDRAM_Q_DLY", 1);
            push_kv_u32(&mut out, "SDRAM_PHASE", 3);
            push_kv_u32(&mut out, "SDRAM_TRFC", 60);
            push_kv_u32(&mut out, "SDRAM_TRP", 18);
            push_kv_u32(&mut out, "SDRAM_TRCD", 18);
            push_kv_u32(&mut out, "SDRAM_TRRD", 12);
            push_kv_u32(&mut out, "SDRAM_TWTR", 20);
            push_kv_u32(&mut out, "SDRAM_TRTW", 60);
            push_kv_u32(&mut out, "SDRAM_TWR", 60);
            push_kv_u32(&mut out, "SDRAM_TRC", 55);
            push_kv_u32(&mut out, "SDRAM_DQS_DLY_TRM", 0);
            push_kv_u32(&mut out, "SDRAM_UDQS_DLY_TRM", 10);
            push_kv_u32(&mut out, "SDRAM_LDQS_DLY_TRM", 10);
            push_kv_u32(&mut out, "SDRAM_DQ_DLY_INNER_TRM", 0);
        }
    }

    out
}

fn align_up(v: usize, align: usize) -> usize {
    (v + align - 1) & !(align - 1)
}

/// Prepare a flashable image from user-supplied firmware bytes.
///
/// - If `raw_or_image` is already a complete `SDFILE` flash image (`jl_isd.bin`),
///   it is returned unchanged.
/// - Otherwise it is treated as a raw JieLi application binary (`app.bin` / `*_QIO_*.bin`)
///   and wrapped into a full `SDFILE` flash image using the embedded `uboot` and
///   chip configuration for `chip`.
pub fn prepare_flash_image(
    chip: JieliChip,
    raw_or_image: &[u8],
    flash_size_bytes: Option<u32>,
) -> Result<Vec<u8>, FlashError> {
    if raw_or_image.is_empty() {
        return Err(FlashError::Plugin(
            "Cannot flash empty JieLi firmware".into(),
        ));
    }
    if is_sdfile_flash_image(raw_or_image) {
        log::info!(
            "Detected complete JieLi SDFILE image ({} bytes); flashing directly",
            raw_or_image.len()
        );
        return Ok(raw_or_image.to_vec());
    }

    let flash_size = flash_size_bytes.unwrap_or_else(|| chip.default_flash_size());
    let key_mac_addr = flash_size.saturating_sub(SECTOR_SIZE as u32);

    let JieliBundle {
        uboot: uboot_plain,
        cfg_tool,
        ..
    } = chip.load_bundle()?;
    if uboot_plain.len() < 16 {
        return Err(FlashError::Plugin(
            "JieLi uboot payload is too small".into(),
        ));
    }
    let uboot_hcrc = crc16_ccitt_init(&uboot_plain, 0);
    let mut uboot_enc = uboot_plain;
    jl_enc_cipher(&mut uboot_enc[..16], 0xFFFF);
    jl_enc_cipher(&mut uboot_enc[16..], 0xFFFF);

    let cfg_bin = build_isd_config_bin(chip);
    let cfg_hcrc = crc16_ccitt_init(&cfg_bin, 0);

    let uboot_addr = 0x0000_00A0u32;
    let cfg_addr = uboot_addr + uboot_enc.len() as u32;
    let app_dir_addr = align_up((cfg_addr as usize) + cfg_bin.len(), SECTOR_SIZE) as u32;

    let cfg_tool_hcrc = crc16_ccitt_init(&cfg_tool, 0);

    let app_hcrc = crc16_ccitt_init(raw_or_image, 0);
    let app_bin_rel_offset = 0x0000_0120u32;
    let cfg_tool_rel_offset = app_bin_rel_offset + raw_or_image.len() as u32;
    let app_total_len = cfg_tool_rel_offset + cfg_tool.len() as u32;
    let ext_reserved_len = 64u32;
    let image_total_len = align_up(
        app_dir_addr as usize + (app_total_len + ext_reserved_len) as usize,
        SECTOR_SIZE,
    );

    if image_total_len as u32 > DEFAULT_TUYAOPEN_ADDR {
        let fixed_overhead =
            app_dir_addr + app_bin_rel_offset + cfg_tool.len() as u32 + ext_reserved_len;
        let max_app_bytes = DEFAULT_TUYAOPEN_ADDR.saturating_sub(fixed_overhead);
        return Err(FlashError::Plugin(format!(
            "JieLi {:?} firmware image ({} B -> 0x{:X} B packaged) exceeds TUYAOPEN partition at 0x{:08X}; maximum raw app.bin size is {} B ({:.1} KiB)",
            chip,
            raw_or_image.len(),
            image_total_len,
            DEFAULT_TUYAOPEN_ADDR,
            max_app_bytes,
            max_app_bytes as f64 / 1024.0
        )));
    }
    if DEFAULT_TUYAOPEN_ADDR + DEFAULT_TUYAOPEN_LEN + DEFAULT_BTIF_LEN > key_mac_addr {
        return Err(FlashError::Plugin(format!(
            "JieLi {:?} flash size (0x{:X}) is too small for TUYAOPEN/BTIF/key_mac layout",
            chip, flash_size
        )));
    }

    let mut image = vec![0xFFu8; image_total_len];

    // 0x0000..0x0020: SDFILE_FLASH_HEAD_V2
    let fh = encode_flash_head_v2(chip, key_mac_addr);
    image[..32].copy_from_slice(&fh);

    let dir_res = match chip {
        JieliChip::Wl82 => 0xFF,
        JieliChip::Wl83 => 0x02,
    };
    let vm_res = match chip {
        JieliChip::Wl82 => 0x80,
        JieliChip::Wl83 => 0x81,
    };

    // 0x0020..0x00A0: Root SDFILE directory entries (ENC cipher, key 0xFFFF)
    let root_entries = [
        encode_sdfile_entry(
            uboot_hcrc,
            uboot_addr,
            uboot_enc.len() as u32,
            0x00,
            0x00,
            0,
            b"uboot.boot",
        ),
        encode_sdfile_entry(
            cfg_hcrc,
            cfg_addr,
            cfg_bin.len() as u32,
            0x02,
            0x80,
            0,
            b"isd_config.ini",
        ),
        encode_sdfile_entry(
            0xFFFF,
            app_dir_addr,
            0xFFFF_FFFF,
            0x81,
            dir_res,
            0,
            b"app_dir_head",
        ),
        encode_sdfile_entry(
            0xFFFF,
            key_mac_addr,
            SECTOR_SIZE as u32,
            0x12,
            0x01,
            0xFFFF,
            b"key_mac",
        ),
    ];
    for (i, mut ent) in root_entries.into_iter().enumerate() {
        jl_enc_cipher(&mut ent, 0xFFFF);
        let dst = 0x20 + i * 32;
        image[dst..dst + 32].copy_from_slice(&ent);
    }

    // 0x00A0..: uboot.boot and isd_config.ini
    image[uboot_addr as usize..uboot_addr as usize + uboot_enc.len()].copy_from_slice(&uboot_enc);
    image[cfg_addr as usize..cfg_addr as usize + cfg_bin.len()].copy_from_slice(&cfg_bin);

    // App directory header (`app_area_head` + `app.bin` + SDK VM/TUYAOPEN/BTIF partitions)
    let code_end = image_total_len as u32;
    let vm_addr = code_end;
    let vm_len = DEFAULT_TUYAOPEN_ADDR.saturating_sub(vm_addr);
    let btif_addr = DEFAULT_TUYAOPEN_ADDR + DEFAULT_TUYAOPEN_LEN;

    let user_addr = btif_addr + DEFAULT_BTIF_LEN;

    let mut sub_entries = [
        encode_sdfile_entry(
            app_hcrc,
            app_bin_rel_offset,
            raw_or_image.len() as u32,
            0x82,
            0xFF,
            0,
            b"app.bin",
        ),
        encode_sdfile_entry(
            cfg_tool_hcrc,
            cfg_tool_rel_offset,
            cfg_tool.len() as u32,
            0x82,
            0xFF,
            0,
            b"cfg_tool.bin",
        ),
        encode_sdfile_entry(0xFFFF, vm_addr, vm_len, 0x12, vm_res, 0, b"VM"),
        encode_sdfile_entry(0xFFFF, 0, code_end, 0x92, 0x82, 0, b"PRCT"),
        encode_sdfile_entry(
            0xFFFF,
            DEFAULT_TUYAOPEN_ADDR,
            DEFAULT_TUYAOPEN_LEN,
            0x92,
            0x81,
            0,
            b"TUYAOPEN",
        ),
        encode_sdfile_entry(0xFFFF, btif_addr, DEFAULT_BTIF_LEN, 0x92, 0x81, 1, b"BTIF"),
    ];
    // Fix special fixed markers found in vendor `PRCT` / `BTIF` / `VM` headers (`[28..32]`)
    sub_entries[2][28..32].copy_from_slice(&[0x00, 0x80, 0x00, 0x00]);
    let crc2 = crc16_ccitt_init(&sub_entries[2][2..], 0);
    sub_entries[2][0..2].copy_from_slice(&crc2.to_le_bytes());

    sub_entries[3][28..32].copy_from_slice(b"CODE");
    let crc3 = crc16_ccitt_init(&sub_entries[3][2..], 0);
    sub_entries[3][0..2].copy_from_slice(&crc3.to_le_bytes());

    sub_entries[5][28..32].copy_from_slice(b"AUTO");
    let crc5 = crc16_ccitt_init(&sub_entries[5][2..], 0);
    sub_entries[5][0..2].copy_from_slice(&crc5.to_le_bytes());

    // Build entire app_area (256B directory + 32B 0xFF pad + app.bin + cfg_tool.bin + EXT_RESERVED)
    // and encrypt with SFC cipher.
    let mut area_buf = vec![0xFFu8; (app_total_len + ext_reserved_len) as usize];
    for (i, sub) in sub_entries.iter().enumerate() {
        let dst = 0x20 + i * 32;
        area_buf[dst..dst + 32].copy_from_slice(sub);
    }
    area_buf[app_bin_rel_offset as usize..cfg_tool_rel_offset as usize]
        .copy_from_slice(raw_or_image);
    area_buf[cfg_tool_rel_offset as usize..app_total_len as usize].copy_from_slice(&cfg_tool);

    let area_hcrc = crc16_ccitt_init(&area_buf[0x20..app_total_len as usize], 0);
    let area_ent = encode_sdfile_entry(
        area_hcrc,
        chip.app_entry_addr(),
        app_total_len,
        0x83,
        dir_res,
        0,
        b"app_area_head",
    );
    area_buf[..32].copy_from_slice(&area_ent);

    let ext_off = app_total_len as usize;
    let mut user_ent =
        encode_sdfile_entry(0xFFFF, user_addr, DEFAULT_USER_LEN, 0x92, 0x81, 1, b"USER");
    user_ent[28..32].copy_from_slice(b"AUTO");
    let user_crc = crc16_ccitt_init(&user_ent[2..], 0);
    user_ent[0..2].copy_from_slice(&user_crc.to_le_bytes());
    area_buf[ext_off + 32..ext_off + 64].copy_from_slice(&user_ent);

    let ext_hcrc = crc16_ccitt_init(&area_buf[ext_off + 32..ext_off + 64], 0);
    let ext_ent = encode_sdfile_entry(ext_hcrc, 0x20, 0x40, 0x93, 0xFF, 0, b"EXT_RESERVED");
    area_buf[ext_off..ext_off + 32].copy_from_slice(&ext_ent);

    jl_sfc_cipher(&mut area_buf, 0, 0xFFFF, 32);

    let area_start = app_dir_addr as usize;
    image[area_start..area_start + area_buf.len()].copy_from_slice(&area_buf);

    log::info!(
        "Built standalone JieLi {:?} SDFILE image: app={} B -> total={} B (app_area@0x{:X})",
        chip,
        raw_or_image.len(),
        image.len(),
        app_dir_addr
    );

    Ok(image)
}

/// Prepared flash segment ready for erasing and writing.
#[derive(Debug, Clone)]
pub struct PreparedSegment {
    pub start_addr: u32,
    pub data: Vec<u8>,
}

/// Prepare all firmware segments (wrapping `0x00000000` raw `app.bin` in `SDFILE`
/// and checking for sector overlaps) before any flash erase occurs.
pub fn prepare_flash_segments(
    chip: JieliChip,
    raw_segments: Vec<(u32, Vec<u8>)>,
) -> Result<Vec<PreparedSegment>, FlashError> {
    let mut prepared = Vec::with_capacity(raw_segments.len());
    for (start_addr, raw_data) in raw_segments {
        let data = if start_addr == 0 {
            prepare_flash_image(chip, &raw_data, None)?
        } else {
            raw_data
        };
        prepared.push(PreparedSegment { start_addr, data });
    }

    // Check sector-aligned range overlaps before erasing any flash.
    let mut ranges: Vec<(usize, u64, u64)> = prepared
        .iter()
        .enumerate()
        .map(|(idx, seg)| {
            let start = seg.start_addr as u64;
            let aligned_end =
                align_up(seg.start_addr as usize + seg.data.len(), SECTOR_SIZE) as u64;
            (idx, start, aligned_end)
        })
        .collect();
    ranges.sort_by_key(|&(_, start, _)| start);
    for pair in ranges.windows(2) {
        let (idx_a, start_a, end_a) = pair[0];
        let (idx_b, start_b, end_b) = pair[1];
        if start_b < end_a {
            return Err(FlashError::Plugin(format!(
                "JieLi flash segments #{} (0x{:08X}..0x{:08X}) and #{} (0x{:08X}..0x{:08X}) overlap after SDFILE packaging/sector alignment",
                idx_a + 1,
                start_a,
                end_a,
                idx_b + 1,
                start_b,
                end_b
            )));
        }
    }

    Ok(prepared)
}

/// Read all segments from a [`FlashJob`], package `0x00000000` raw `app.bin`
/// images into `SDFILE`, and validate partition & overlap constraints before
/// any flash erase occurs.
pub fn load_and_prepare_job_segments(
    job: &crate::job::FlashJob,
    chip: JieliChip,
) -> Result<Vec<PreparedSegment>, FlashError> {
    let mut raw_segments = Vec::new();
    if let Some(segments) = &job.segments {
        if !segments.is_empty() {
            for seg in segments {
                let start_addr = super::parse_hex_u32(Some(&seg.start_addr), 0x00000000)?;
                let data = std::fs::read(&seg.firmware_path).map_err(|e| {
                    FlashError::Plugin(format!(
                        "failed to read firmware file {}: {}",
                        seg.firmware_path, e
                    ))
                })?;
                raw_segments.push((start_addr, data));
            }
            return prepare_flash_segments(chip, raw_segments);
        }
    }

    let firmware_path = job
        .firmware_path
        .as_deref()
        .ok_or_else(|| FlashError::Plugin("JieLi flash requires firmware_path (-f)".into()))?;
    let start_addr = super::parse_hex_u32(job.flash_start_hex.as_deref(), 0x00000000)?;
    let data = std::fs::read(firmware_path).map_err(|e| {
        FlashError::Plugin(format!(
            "failed to read firmware file {}: {}",
            firmware_path, e
        ))
    })?;
    raw_segments.push((start_addr, data));
    prepare_flash_segments(chip, raw_segments)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_and_detects_wl83_sdfile_image() {
        let fake_app = vec![0x5Au8; 4096];
        assert!(!is_sdfile_flash_image(&fake_app));
        let image = prepare_flash_image(JieliChip::Wl83, &fake_app, None).unwrap();
        assert!(is_sdfile_flash_image(&image));
        assert_eq!(image.len() % SECTOR_SIZE, 0);
        // Second pass leaves complete SDFILE image unchanged
        let passthrough = prepare_flash_image(JieliChip::Wl83, &image, None).unwrap();
        assert_eq!(passthrough, image);
        // Entire app_area (0x7000..0x7120 + app.len() + cfg_tool.len()) is SFC-encrypted with app.bin at +0x120
        let cfg_tool = JieliChip::Wl83.cfg_tool_payload().unwrap();
        let total = 0x120 + fake_app.len() + cfg_tool.len();
        let mut dec = image[0x7000..0x7000 + total].to_vec();
        jl_sfc_cipher(&mut dec, 0, 0xFFFF, 32);
        assert_eq!(&dec[0x120..0x120 + fake_app.len()], &fake_app[..]);
        assert_eq!(&dec[0x120 + fake_app.len()..], &cfg_tool[..]);
    }

    #[test]
    fn builds_and_detects_wl82_sdfile_image() {
        let fake_app = vec![0xA5u8; 2048];
        let image = prepare_flash_image(JieliChip::Wl82, &fake_app, None).unwrap();
        assert!(is_sdfile_flash_image(&image));
        assert_eq!(image.len() % SECTOR_SIZE, 0);
        // Entire app_area (0x4000..0x4120 + app.len() + cfg_tool.len()) is SFC-encrypted with app.bin at +0x120
        let cfg_tool = JieliChip::Wl82.cfg_tool_payload().unwrap();
        let total = 0x120 + fake_app.len() + cfg_tool.len();
        let mut dec = image[0x4000..0x4000 + total].to_vec();
        jl_sfc_cipher(&mut dec, 0, 0xFFFF, 32);
        assert_eq!(&dec[0x120..0x120 + fake_app.len()], &fake_app[..]);
        assert_eq!(&dec[0x120 + fake_app.len()..], &cfg_tool[..]);

        let mut head = [0u8; 32];
        head.copy_from_slice(&image[..32]);
        jl_enc_cipher(&mut head, 0xFFFF);
        assert_eq!(head[12], 0x10);
    }

    #[test]
    fn verifies_flash_head_root_dirs_and_app_area_header_crcs() {
        let fake_app: Vec<u8> = (0..6144).map(|i| (i & 0xFF) as u8).collect();
        let image = prepare_flash_image(JieliChip::Wl83, &fake_app, None).unwrap();

        // On flash, [4..8] ("0.01") and [16..32] (PID) remain ASCII while metadata + CRC decrypt once.
        assert_eq!(&image[4..8], b"0.01");
        assert!(image[16..32].starts_with(b"AC792N_STORY"));

        let mut head = [0u8; 32];
        head.copy_from_slice(&image[..32]);
        jl_enc_cipher(&mut head, 0xFFFF);
        let head_crc = u16::from_le_bytes([head[0], head[1]]);
        assert_eq!(head_crc, crc16_ccitt_init(&head[2..], 0));
        assert_eq!(head[2], 0x20);
        assert_eq!(&head[12..16], &[0x1B, 0x10, 0xA4, 0xFF]);

        // Verify root directory entry 0 ("uboot.boot") and decrypt uboot payload CRC
        let mut uboot_ent = [0u8; 32];
        uboot_ent.copy_from_slice(&image[0x20..0x40]);
        jl_enc_cipher(&mut uboot_ent, 0xFFFF);
        assert_eq!(
            u16::from_le_bytes([uboot_ent[0], uboot_ent[1]]),
            crc16_ccitt_init(&uboot_ent[2..], 0)
        );
        let uboot_hcrc = u16::from_le_bytes([uboot_ent[2], uboot_ent[3]]);
        let uboot_off =
            u32::from_le_bytes([uboot_ent[4], uboot_ent[5], uboot_ent[6], uboot_ent[7]]) as usize;
        let uboot_len =
            u32::from_le_bytes([uboot_ent[8], uboot_ent[9], uboot_ent[10], uboot_ent[11]]) as usize;
        assert_eq!(uboot_off, 0x00A0);
        let mut uboot_plain = image[uboot_off..uboot_off + uboot_len].to_vec();
        jl_enc_cipher(&mut uboot_plain[..16], 0xFFFF);
        jl_enc_cipher(&mut uboot_plain[16..], 0xFFFF);
        assert_eq!(uboot_hcrc, crc16_ccitt_init(&uboot_plain, 0));

        // Verify full app_area + EXT_RESERVED @ 0x7000 under SFC cipher
        let cfg_tool = JieliChip::Wl83.cfg_tool_payload().unwrap();
        let area_len = 0x120 + fake_app.len() + cfg_tool.len();
        let mut area = image[0x7000..0x7000 + area_len + 64].to_vec();
        jl_sfc_cipher(&mut area, 0, 0xFFFF, 32);
        let area0_hcrc = u16::from_le_bytes([area[2], area[3]]);
        assert_eq!(area0_hcrc, crc16_ccitt_init(&area[0x20..area_len], 0));
        let app_sub = &area[0x20..0x40];
        assert_eq!(app_sub[12], 0x82);
        assert_eq!(
            u32::from_le_bytes([app_sub[4], app_sub[5], app_sub[6], app_sub[7]]),
            0x120
        );
        assert_eq!(
            u16::from_le_bytes([app_sub[0], app_sub[1]]),
            crc16_ccitt_init(&app_sub[2..], 0)
        );
        let app_sub_hcrc = u16::from_le_bytes([app_sub[2], app_sub[3]]);
        assert_eq!(app_sub_hcrc, crc16_ccitt_init(&fake_app, 0));
        assert!(area[area_len + 16..area_len + 32].starts_with(b"EXT_RESERVED\0"));
    }

    #[test]
    fn rejects_truncated_sdfile_image() {
        let fake_app = vec![0x5Au8; 4096];
        let image = prepare_flash_image(JieliChip::Wl83, &fake_app, None).unwrap();
        assert!(is_sdfile_flash_image(&image));
        assert!(!is_sdfile_flash_image(&image[..256]));
        assert!(!is_sdfile_flash_image(&image[..0x7100]));
    }

    #[test]
    fn rejects_oversized_app_exceeding_tuyaopen_partition() {
        let oversized = vec![0xAAu8; 3 * 1024 * 1024];
        let err = prepare_flash_image(JieliChip::Wl83, &oversized, None).unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("TUYAOPEN"), "unexpected error: {}", msg);
    }

    #[test]
    fn rejects_overlapping_segments_after_sdfile_packaging() {
        let app_64k = vec![0x5Au8; 64 * 1024];
        let extra = vec![0x11u8; 4096];
        let err = prepare_flash_segments(
            JieliChip::Wl83,
            vec![(0x0000_0000, app_64k), (0x0001_0000, extra)],
        )
        .unwrap_err();
        assert!(err.to_string().contains("overlap"));
    }
}
