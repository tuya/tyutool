//! Pure Rust USB Mass Storage (SCSI Generic BOT) transport & flasher for JieLi chips.
//!
//! Directly communicates with JieLi devices via SCSI Command Descriptor Blocks (CDBs)
//! over OS SCSI interfaces (such as Linux `/dev/sg*` via `SG_IO` ioctl), providing
//! native flashing, erasing, reading, resetting, and probing without Python dependencies.

use std::fs::File;
use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
#[allow(unused_imports)]
use std::thread::sleep;
use std::time::Duration;
#[allow(unused_imports)]
use std::time::Instant;

use super::crypto::{
    decrypt_loader_response, encrypt_loader_cdb, AesLoaderCipher, JlLoaderCrypto, XorSwapCipher,
};
use super::firmware::JieliChip;
use super::{
    build_jieli_cdb, crc16_ccitt, parse_hex_u32, SC_PROBE_CHIP, SC_PROBE_FLASH_ID, SC_RESET,
};
use crate::error::FlashError;
use crate::flash_event::{FlashEvent, FlashMilestone, FlashPhase};
use crate::job::FlashJob;

const SCSI_CHUNK_SIZE: usize = 4096;
const SECTOR_SIZE: u32 = 4096;
const BLOCK_SIZE: u32 = 65536;

pub const SUBCMD_HARDWARE_CRC: u8 = 0x13;

#[cfg(target_os = "linux")]
const SG_IO: std::os::raw::c_ulong = 0x2285;
#[cfg(target_os = "linux")]
const SG_DXFER_NONE: std::os::raw::c_int = -1;
#[cfg(target_os = "linux")]
const SG_DXFER_TO_DEV: std::os::raw::c_int = -2;
#[cfg(target_os = "linux")]
const SG_DXFER_FROM_DEV: std::os::raw::c_int = -3;

#[cfg(target_os = "linux")]
#[repr(C)]
#[derive(Debug)]
pub struct SgIoHdr {
    pub interface_id: std::os::raw::c_int,
    pub dxfer_direction: std::os::raw::c_int,
    pub cmd_len: u8,
    pub mx_sb_len: u8,
    pub iovec_count: u16,
    pub dxfer_len: u32,
    pub dxferp: *mut std::ffi::c_void,
    pub cmdp: *mut u8,
    pub sbp: *mut u8,
    pub timeout: u32,
    pub flags: u32,
    pub pack_id: std::os::raw::c_int,
    pub usr_ptr: *mut std::ffi::c_void,
    pub status: u8,
    pub masked_status: u8,
    pub msg_status: u8,
    pub sb_len_wr: u8,
    pub host_status: u16,
    pub driver_status: u16,
    pub resid: std::os::raw::c_int,
    pub duration: u32,
    pub info: u32,
}

#[cfg(target_os = "linux")]
extern "C" {
    fn ioctl(fd: std::os::raw::c_int, request: std::os::raw::c_ulong, ...) -> std::os::raw::c_int;
}

#[cfg(target_os = "windows")]
const IOCTL_SCSI_PASS_THROUGH_DIRECT: u32 = 0x0004D014;
#[cfg(target_os = "windows")]
const SCSI_IOCTL_DATA_OUT: u8 = 0;
#[cfg(target_os = "windows")]
const SCSI_IOCTL_DATA_IN: u8 = 1;
#[cfg(target_os = "windows")]
const SCSI_IOCTL_DATA_UNSPECIFIED: u8 = 2;
#[cfg(target_os = "windows")]
const GENERIC_READ: u32 = 0x80000000;
#[cfg(target_os = "windows")]
const GENERIC_WRITE: u32 = 0x40000000;
#[cfg(target_os = "windows")]
const FILE_SHARE_READ: u32 = 0x00000001;
#[cfg(target_os = "windows")]
const FILE_SHARE_WRITE: u32 = 0x00000002;
#[cfg(target_os = "windows")]
const OPEN_EXISTING: u32 = 3;

#[cfg(target_os = "windows")]
#[repr(C)]
pub struct ScsiPassThroughDirect {
    pub length: u16,
    pub scsi_status: u8,
    pub path_id: u8,
    pub target_id: u8,
    pub lun: u8,
    pub cdb_length: u8,
    pub sense_info_length: u8,
    pub data_in: u8,
    pub _pad1: [u8; 3],
    pub data_transfer_length: u32,
    pub timeout_value: u32,
    pub _pad2: [u8; 4],
    pub data_buffer: *mut std::ffi::c_void,
    pub sense_info_offset: u32,
    pub cdb: [u8; 16],
    pub _pad3: [u8; 4],
}

#[cfg(target_os = "windows")]
#[repr(C)]
struct SptiWithSense {
    spti: ScsiPassThroughDirect,
    sense: [u8; 32],
}

#[cfg(target_os = "windows")]
extern "system" {
    fn CreateFileW(
        lpFileName: *const u16,
        dwDesiredAccess: u32,
        dwShareMode: u32,
        lpSecurityAttributes: *mut std::ffi::c_void,
        dwCreationDisposition: u32,
        dwFlagsAndAttributes: u32,
        hTemplateFile: *mut std::ffi::c_void,
    ) -> *mut std::ffi::c_void;

    fn DeviceIoControl(
        hDevice: *mut std::ffi::c_void,
        dwIoControlCode: u32,
        lpInBuffer: *mut std::ffi::c_void,
        nInBufferSize: u32,
        lpOutBuffer: *mut std::ffi::c_void,
        nOutBufferSize: u32,
        lpBytesReturned: *mut u32,
        lpOverlapped: *mut std::ffi::c_void,
    ) -> i32;

    fn CloseHandle(hObject: *mut std::ffi::c_void) -> i32;

    fn GetLogicalDrives() -> u32;

    fn GetDriveTypeW(lpRootPathName: *const u16) -> u32;
}

/// USB Mass Storage SCSI transport.
pub struct JlScsiTransport {
    #[cfg(target_os = "linux")]
    file: File,
    #[cfg(target_os = "linux")]
    usb_port_id: Option<String>,
    #[cfg(target_os = "windows")]
    handle: *mut std::ffi::c_void,
    #[allow(dead_code)]
    pub node_path: String,
    pub is_uboot: bool,
    pub is_ram_loader: bool,
    pub product: String,
    pub encrypted_session: bool,
    pub session_seq: u32,
    pub loader_crypto: JlLoaderCrypto,
    maskrom_rand_state: u32,
}

#[cfg(target_os = "linux")]
fn linux_usb_port_id(sg_name: &str) -> Option<String> {
    let dev_path =
        std::fs::canonicalize(format!("/sys/class/scsi_generic/{}/device", sg_name)).ok()?;
    let mut cur = dev_path.as_path();
    while let Some(parent) = cur.parent() {
        if cur.join("idVendor").exists() && cur.join("busnum").exists() {
            return Some(cur.to_string_lossy().into_owned());
        }
        cur = parent;
    }
    None
}

#[cfg(target_os = "windows")]
unsafe impl Send for JlScsiTransport {}
#[cfg(target_os = "windows")]
unsafe impl Sync for JlScsiTransport {}

#[cfg(target_os = "windows")]
impl Drop for JlScsiTransport {
    fn drop(&mut self) {
        if !self.handle.is_null() && self.handle != (-1isize as *mut std::ffi::c_void) {
            unsafe {
                CloseHandle(self.handle);
            }
            self.handle = std::ptr::null_mut();
        }
    }
}

impl JlScsiTransport {
    /// Discover connected JieLi USB SCSI device and establish communication (with soft-jump enabled).
    pub fn open(wait_duration: Duration, cancel: &AtomicBool) -> Result<Self, FlashError> {
        Self::open_internal(wait_duration, cancel, true)
    }

    /// Discover connected JieLi USB SCSI device for non-destructive probe (without soft-jump).
    pub fn open_probe_only(
        wait_duration: Duration,
        cancel: &AtomicBool,
    ) -> Result<Self, FlashError> {
        Self::open_internal(wait_duration, cancel, false)
    }

    fn open_internal(
        wait_duration: Duration,
        cancel: &AtomicBool,
        allow_soft_jump: bool,
    ) -> Result<Self, FlashError> {
        #[cfg(target_os = "linux")]
        {
            use std::fs::OpenOptions;

            let mut start = Instant::now();
            let mut soft_jump_triggered = false;

            while start.elapsed() < wait_duration {
                if cancel.load(Ordering::Relaxed) {
                    return Err(FlashError::Cancelled);
                }

                // Scan /dev/sg0 .. /dev/sg31
                for i in 0..32 {
                    let sg_name = format!("sg{}", i);
                    let sysfs_path = format!("/sys/class/scsi_generic/{}/device", sg_name);

                    // Skip non-disk devices (e.g. CDROM type 5) to prevent hanging on empty optical drives
                    if let Ok(dev_type) = std::fs::read_to_string(format!("{}/type", sysfs_path)) {
                        if dev_type.trim() != "0" {
                            continue;
                        }
                    }

                    // Pre-check vendor/model from sysfs when available
                    let sys_vendor = std::fs::read_to_string(format!("{}/vendor", sysfs_path))
                        .unwrap_or_default();
                    let sys_model = std::fs::read_to_string(format!("{}/model", sysfs_path))
                        .unwrap_or_default();
                    if !sys_vendor.is_empty() || !sys_model.is_empty() {
                        let sys_ident = format!("{} {}", sys_vendor, sys_model).to_uppercase();
                        let is_jieli_sys = [
                            "JIELI", "UBOOT", "WL80", "WL82", "WL83", "AC79", "LOADER", "BR21",
                            "BR23",
                        ]
                        .iter()
                        .any(|k| sys_ident.contains(k));
                        if !is_jieli_sys {
                            continue;
                        }
                    }

                    let path = format!("/dev/{}", sg_name);
                    let mut file = match OpenOptions::new().read(true).write(true).open(&path) {
                        Ok(f) => f,
                        Err(e) => {
                            if !sys_vendor.is_empty() || !sys_model.is_empty() {
                                log::warn!(
                                    "Found JieLi device at {} ({}/{}) but cannot open: {}",
                                    path,
                                    sys_vendor.trim(),
                                    sys_model.trim(),
                                    e
                                );
                            }
                            continue;
                        }
                    };

                    // Send SCSI INQUIRY (CDB 0x12)
                    let mut inquiry_cdb = [0u8; 16];
                    inquiry_cdb[0] = 0x12;
                    inquiry_cdb[4] = 36;

                    let mut resp = [0u8; 36];
                    if let Ok(()) = Self::sg_io_transfer_raw(
                        &mut file,
                        &inquiry_cdb,
                        None,
                        Some(&mut resp),
                        Duration::from_millis(500),
                    ) {
                        let vendor = String::from_utf8_lossy(&resp[8..16]).trim().to_string();
                        let product = String::from_utf8_lossy(&resp[16..32]).trim().to_string();
                        let revision = String::from_utf8_lossy(&resp[32..36]).trim().to_string();
                        let ident = format!("{} {}", vendor, product).to_uppercase();

                        let is_jieli = [
                            "JIELI", "UBOOT", "WL80", "WL82", "WL83", "AC79", "LOADER", "BR21",
                            "BR23",
                        ]
                        .iter()
                        .any(|k| ident.contains(k));

                        if is_jieli {
                            let is_ram_loader = product.to_uppercase().contains("WL80UBOOT")
                                || product.to_uppercase().contains("LOADER")
                                || revision == "3.00";
                            let is_uboot =
                                product.to_uppercase().contains("UBOOT") && !is_ram_loader;

                            if !is_uboot && !is_ram_loader {
                                if allow_soft_jump && !soft_jump_triggered {
                                    log::info!(
                                        "Target {} is in application mode ({} {}). Sending SCSI soft-jump (0xFD)...",
                                        path, vendor, product
                                    );
                                    let mut jump_cdb = [0u8; 16];
                                    jump_cdb[0] = 0xFD;
                                    let _ = Self::sg_io_transfer_raw(
                                        &mut file,
                                        &jump_cdb,
                                        None,
                                        None,
                                        Duration::from_millis(500),
                                    );
                                    soft_jump_triggered = true;
                                    sleep(Duration::from_millis(1500));
                                    start = Instant::now();
                                    break;
                                } else if !allow_soft_jump {
                                    return Ok(Self {
                                        file,
                                        usb_port_id: linux_usb_port_id(&sg_name),
                                        node_path: path,
                                        is_uboot: false,
                                        is_ram_loader: false,
                                        product: format!("{} (Application Mode - UDISK)", vendor),
                                        encrypted_session: false,
                                        session_seq: 0,
                                        loader_crypto: JlLoaderCrypto::None,
                                        maskrom_rand_state: 0x2026_1125,
                                    });
                                }
                            }

                            log::info!(
                                "Connected to JieLi USB SCSI device at {} ({} {})",
                                path,
                                vendor,
                                product
                            );
                            return Ok(Self {
                                file,
                                usb_port_id: linux_usb_port_id(&sg_name),
                                node_path: path,
                                is_uboot,
                                is_ram_loader,
                                product: format!("{} {}", vendor, product).trim().to_string(),
                                encrypted_session: is_ram_loader,
                                session_seq: 0,
                                loader_crypto: JlLoaderCrypto::None,
                                maskrom_rand_state: 0x2026_1125,
                            });
                        }
                    }
                }

                sleep(Duration::from_millis(200));
            }

            Err(FlashError::Plugin(
                "No JieLi USB SCSI device found within timeout. If inside a virtual machine (like VMware), please ensure the USB device (VID 4C4A / 3654) is connected to this VM; or hold UPDATE and press RST to enter download mode."
                    .into(),
            ))
        }

        #[cfg(target_os = "windows")]
        {
            let mut start = Instant::now();
            let mut soft_jump_triggered = false;

            while start.elapsed() < wait_duration {
                if cancel.load(Ordering::Relaxed) {
                    return Err(FlashError::Cancelled);
                }

                let drive_mask = unsafe { GetLogicalDrives() };
                for drive_bit in 0..26 {
                    if (drive_mask & (1 << drive_bit)) == 0 {
                        continue;
                    }
                    let letter = (b'A' + drive_bit) as char;

                    let root_path: Vec<u16> = format!("{}:\\", letter)
                        .encode_utf16()
                        .chain(Some(0))
                        .collect();
                    let drive_type = unsafe { GetDriveTypeW(root_path.as_ptr()) };
                    if drive_type == 0 || drive_type == 1 || drive_type == 5 {
                        continue;
                    }

                    let vol_path: Vec<u16> = format!("\\\\.\\{}:", letter)
                        .encode_utf16()
                        .chain(Some(0))
                        .collect();
                    let handle = unsafe {
                        CreateFileW(
                            vol_path.as_ptr(),
                            GENERIC_READ | GENERIC_WRITE,
                            FILE_SHARE_READ | FILE_SHARE_WRITE,
                            std::ptr::null_mut(),
                            OPEN_EXISTING,
                            0,
                            std::ptr::null_mut(),
                        )
                    };
                    if handle.is_null() || handle == (-1isize as *mut std::ffi::c_void) {
                        continue;
                    }

                    let mut inquiry_cdb = [0u8; 16];
                    inquiry_cdb[0] = 0x12;
                    inquiry_cdb[4] = 36;
                    let mut resp = [0u8; 36];

                    if Self::spti_transfer_raw(
                        handle,
                        &inquiry_cdb,
                        None,
                        Some(&mut resp),
                        Duration::from_millis(500),
                    )
                    .is_ok()
                    {
                        let vendor = String::from_utf8_lossy(&resp[8..16]).trim().to_string();
                        let product = String::from_utf8_lossy(&resp[16..32]).trim().to_string();
                        let revision = String::from_utf8_lossy(&resp[32..36]).trim().to_string();
                        let ident = format!("{} {}", vendor, product).to_uppercase();

                        let is_jieli = [
                            "JIELI", "UBOOT", "WL80", "WL82", "WL83", "AC79", "LOADER", "BR21",
                            "BR23",
                        ]
                        .iter()
                        .any(|k| ident.contains(k));

                        if is_jieli {
                            let is_ram_loader = product.to_uppercase().contains("WL80UBOOT")
                                || product.to_uppercase().contains("LOADER")
                                || revision == "3.00";
                            let is_uboot =
                                product.to_uppercase().contains("UBOOT") && !is_ram_loader;

                            if !is_uboot && !is_ram_loader {
                                if allow_soft_jump && !soft_jump_triggered {
                                    log::info!(
                                        "Target {}: is in application mode ({} {}). Sending SCSI soft-jump (0xFD)...",
                                        letter,
                                        vendor,
                                        product
                                    );
                                    let mut jump_cdb = [0u8; 16];
                                    jump_cdb[0] = 0xFD;
                                    let _ = Self::spti_transfer_raw(
                                        handle,
                                        &jump_cdb,
                                        None,
                                        None,
                                        Duration::from_millis(500),
                                    );
                                    unsafe {
                                        CloseHandle(handle);
                                    }
                                    soft_jump_triggered = true;
                                    sleep(Duration::from_millis(2500));
                                    start = Instant::now();
                                    break;
                                } else if !allow_soft_jump {
                                    return Ok(Self {
                                        handle,
                                        node_path: format!("{}:", letter),
                                        is_uboot: false,
                                        is_ram_loader: false,
                                        product: format!("{} (Application Mode - UDISK)", vendor),
                                        encrypted_session: false,
                                        session_seq: 0,
                                        loader_crypto: JlLoaderCrypto::None,
                                        maskrom_rand_state: 0x2026_1125,
                                    });
                                }
                            }

                            log::info!(
                                "Connected to JieLi USB SCSI device at {}: ({} {})",
                                letter,
                                vendor,
                                product
                            );
                            return Ok(Self {
                                handle,
                                node_path: format!("{}:", letter),
                                is_uboot,
                                is_ram_loader,
                                product: format!("{} {}", vendor, product).trim().to_string(),
                                encrypted_session: is_ram_loader,
                                session_seq: 0,
                                loader_crypto: JlLoaderCrypto::None,
                                maskrom_rand_state: 0x2026_1125,
                            });
                        }
                    }

                    unsafe {
                        CloseHandle(handle);
                    }
                }

                sleep(Duration::from_millis(200));
            }

            Err(FlashError::Plugin(
                "No JieLi USB SCSI device found within timeout. Please ensure the USB cable is connected; or hold UPDATE and press RST to enter download mode."
                    .into(),
            ))
        }

        #[cfg(not(any(target_os = "linux", target_os = "windows")))]
        {
            let _ = (wait_duration, cancel, allow_soft_jump);
            Err(FlashError::Plugin(
                "Native USB SCSI transport is currently supported on Linux and Windows. On macOS please specify a serial port (e.g. /dev/cu.*)."
                    .into(),
            ))
        }
    }

    /// Reconnect to JieLi device after USB bus reset triggered by RAM loader execution.
    pub fn reopen(
        &mut self,
        wait_duration: Duration,
        cancel: &AtomicBool,
    ) -> Result<(), FlashError> {
        #[cfg(target_os = "linux")]
        {
            let start = Instant::now();
            sleep(Duration::from_millis(150));

            while start.elapsed() < wait_duration {
                if cancel.load(Ordering::Relaxed) {
                    return Err(FlashError::Cancelled);
                }

                for i in 0..32 {
                    let sg_name = format!("sg{}", i);
                    if let Some(ref expected_port) = self.usb_port_id {
                        if linux_usb_port_id(&sg_name).as_deref() != Some(expected_port.as_str()) {
                            continue;
                        }
                    }
                    let sysfs_path = format!("/sys/class/scsi_generic/{}/device", sg_name);

                    if let Ok(dev_type) = std::fs::read_to_string(format!("{}/type", sysfs_path)) {
                        if dev_type.trim() != "0" {
                            continue;
                        }
                    }

                    let sys_vendor = std::fs::read_to_string(format!("{}/vendor", sysfs_path))
                        .unwrap_or_default();
                    let sys_model = std::fs::read_to_string(format!("{}/model", sysfs_path))
                        .unwrap_or_default();
                    if sys_model.to_uppercase().contains("UDISK") {
                        continue;
                    }
                    if !sys_vendor.is_empty() || !sys_model.is_empty() {
                        let sys_ident = format!("{} {}", sys_vendor, sys_model).to_uppercase();
                        let is_jieli_sys = [
                            "JIELI", "UBOOT", "WL80", "WL82", "WL83", "AC79", "LOADER", "BR21",
                            "BR23",
                        ]
                        .iter()
                        .any(|k| sys_ident.contains(k));
                        if !is_jieli_sys {
                            continue;
                        }
                    }

                    let path = format!("/dev/{}", sg_name);
                    let mut file = match std::fs::OpenOptions::new()
                        .read(true)
                        .write(true)
                        .open(&path)
                    {
                        Ok(f) => f,
                        Err(e) => {
                            if !sys_vendor.is_empty() || !sys_model.is_empty() {
                                log::warn!(
                                    "Found JieLi device at {} ({}/{}) but cannot open: {}",
                                    path,
                                    sys_vendor.trim(),
                                    sys_model.trim(),
                                    e
                                );
                            }
                            continue;
                        }
                    };

                    let mut inquiry_cdb = [0u8; 16];
                    inquiry_cdb[0] = 0x12;
                    inquiry_cdb[4] = 36;

                    let mut resp = [0u8; 36];
                    if let Ok(()) = Self::sg_io_transfer_raw(
                        &mut file,
                        &inquiry_cdb,
                        None,
                        Some(&mut resp),
                        Duration::from_millis(500),
                    ) {
                        let vendor = String::from_utf8_lossy(&resp[8..16]).trim().to_string();
                        let product = String::from_utf8_lossy(&resp[16..32]).trim().to_string();
                        let revision = String::from_utf8_lossy(&resp[32..36]).trim().to_string();
                        let ident = format!("{} {}", vendor, product).to_uppercase();

                        let is_jieli = [
                            "JIELI", "UBOOT", "WL80", "WL82", "WL83", "AC79", "LOADER", "BR21",
                            "BR23",
                        ]
                        .iter()
                        .any(|k| ident.contains(k));

                        if is_jieli {
                            if product.to_uppercase().contains("UDISK") {
                                continue;
                            }
                            // Mask ROM is revision 1.00; RAM Loader is revision 3.00 (WL80UBOOT).
                            // Wait for the RAM Loader to re-enumerate; ignore the old Mask ROM device before it detaches.
                            let is_ram_loader = revision == "3.00"
                                || product.to_uppercase().contains("WL80")
                                || product.to_uppercase().contains("LOADER");
                            if !is_ram_loader {
                                continue;
                            }

                            log::info!(
                                "Reconnected to JieLi USB SCSI device at {} ({} {}, rev {})",
                                path,
                                vendor,
                                product,
                                revision
                            );
                            self.file = file;
                            self.node_path = path;
                            self.product = format!("{} {}", vendor, product).trim().to_string();
                            self.is_uboot = false;
                            return Ok(());
                        }
                    }
                }

                sleep(Duration::from_millis(200));
            }

            Err(FlashError::Plugin(
                "Timeout waiting for JieLi device to re-enumerate after RAM loader execution"
                    .into(),
            ))
        }

        #[cfg(target_os = "windows")]
        {
            let start = Instant::now();

            // Close old handle immediately so Windows PnP can re-enumerate without delay
            if !self.handle.is_null() && self.handle != (-1isize as *mut std::ffi::c_void) {
                unsafe {
                    CloseHandle(self.handle);
                }
                self.handle = std::ptr::null_mut();
            }

            sleep(Duration::from_millis(150));

            while start.elapsed() < wait_duration {
                if cancel.load(Ordering::Relaxed) {
                    return Err(FlashError::Cancelled);
                }

                let drive_mask = unsafe { GetLogicalDrives() };
                for drive_bit in 0..26 {
                    if (drive_mask & (1 << drive_bit)) == 0 {
                        continue;
                    }
                    let letter = (b'A' + drive_bit) as char;
                    if !self.node_path.is_empty() && format!("{}:", letter) != self.node_path {
                        continue;
                    }

                    let root_path: Vec<u16> = format!("{}:\\", letter)
                        .encode_utf16()
                        .chain(Some(0))
                        .collect();
                    let drive_type = unsafe { GetDriveTypeW(root_path.as_ptr()) };
                    if drive_type == 0 || drive_type == 1 || drive_type == 5 {
                        continue;
                    }

                    let vol_path: Vec<u16> = format!("\\\\.\\{}:", letter)
                        .encode_utf16()
                        .chain(Some(0))
                        .collect();
                    let handle = unsafe {
                        CreateFileW(
                            vol_path.as_ptr(),
                            GENERIC_READ | GENERIC_WRITE,
                            FILE_SHARE_READ | FILE_SHARE_WRITE,
                            std::ptr::null_mut(),
                            OPEN_EXISTING,
                            0,
                            std::ptr::null_mut(),
                        )
                    };
                    if handle.is_null() || handle == (-1isize as *mut std::ffi::c_void) {
                        continue;
                    }

                    let mut inquiry_cdb = [0u8; 16];
                    inquiry_cdb[0] = 0x12;
                    inquiry_cdb[4] = 36;
                    let mut resp = [0u8; 36];

                    if Self::spti_transfer_raw(
                        handle,
                        &inquiry_cdb,
                        None,
                        Some(&mut resp),
                        Duration::from_millis(500),
                    )
                    .is_ok()
                    {
                        let vendor = String::from_utf8_lossy(&resp[8..16]).trim().to_string();
                        let product = String::from_utf8_lossy(&resp[16..32]).trim().to_string();
                        let revision = String::from_utf8_lossy(&resp[32..36]).trim().to_string();
                        let ident = format!("{} {}", vendor, product).to_uppercase();

                        let is_jieli = [
                            "JIELI", "UBOOT", "WL80", "WL82", "WL83", "AC79", "LOADER", "BR21",
                            "BR23",
                        ]
                        .iter()
                        .any(|k| ident.contains(k));

                        if is_jieli {
                            if product.to_uppercase().contains("UDISK") {
                                unsafe {
                                    CloseHandle(handle);
                                }
                                continue;
                            }
                            let is_ram_loader = revision == "3.00"
                                || product.to_uppercase().contains("WL80")
                                || product.to_uppercase().contains("LOADER");
                            if !is_ram_loader {
                                log::debug!(
                                    "Reopen saw JieLi device at {}: ({} {}, rev {}), waiting for RAM loader...",
                                    letter,
                                    vendor,
                                    product,
                                    revision
                                );
                                unsafe {
                                    CloseHandle(handle);
                                }
                                continue;
                            }

                            log::info!(
                                "Reconnected to JieLi USB SCSI device at {}: ({} {}, rev {})",
                                letter,
                                vendor,
                                product,
                                revision
                            );
                            self.handle = handle;
                            self.node_path = format!("{}:", letter);
                            self.product = format!("{} {}", vendor, product).trim().to_string();
                            self.is_uboot = false;
                            return Ok(());
                        }
                    }

                    unsafe {
                        CloseHandle(handle);
                    }
                }

                sleep(Duration::from_millis(100));
            }

            Err(FlashError::Plugin(
                "Timeout waiting for JieLi device to re-enumerate after RAM loader execution"
                    .into(),
            ))
        }

        #[cfg(not(any(target_os = "linux", target_os = "windows")))]
        {
            let _ = (wait_duration, cancel);
            Ok(())
        }
    }

    #[cfg(target_os = "linux")]
    fn sg_io_transfer_raw(
        file: &mut File,
        cdb: &[u8; 16],
        data_out: Option<&[u8]>,
        mut data_in: Option<&mut [u8]>,
        timeout: Duration,
    ) -> Result<(), FlashError> {
        use std::os::unix::io::AsRawFd;

        let mut sense_buffer = [0u8; 32];
        let mut hdr: SgIoHdr = unsafe { std::mem::zeroed() };
        hdr.interface_id = b'S' as std::os::raw::c_int;
        hdr.cmd_len = 16;
        hdr.cmdp = cdb.as_ptr() as *mut u8;
        hdr.mx_sb_len = sense_buffer.len() as u8;
        hdr.sbp = sense_buffer.as_mut_ptr();
        hdr.timeout = timeout.as_millis().min(u32::MAX as u128) as u32;

        if let Some(out) = data_out {
            hdr.dxfer_direction = SG_DXFER_TO_DEV;
            hdr.dxfer_len = out.len() as u32;
            hdr.dxferp = out.as_ptr() as *mut std::ffi::c_void;
        } else if let Some(ref mut inp) = data_in {
            hdr.dxfer_direction = SG_DXFER_FROM_DEV;
            hdr.dxfer_len = inp.len() as u32;
            hdr.dxferp = inp.as_mut_ptr() as *mut std::ffi::c_void;
        } else {
            hdr.dxfer_direction = SG_DXFER_NONE;
            hdr.dxfer_len = 0;
            hdr.dxferp = std::ptr::null_mut();
        }

        let ret = unsafe { ioctl(file.as_raw_fd(), SG_IO, &mut hdr) };
        if ret < 0 {
            return Err(FlashError::Plugin(format!(
                "SG_IO ioctl failed: {}",
                std::io::Error::last_os_error()
            )));
        }

        if hdr.status != 0 || hdr.host_status != 0 {
            return Err(FlashError::Plugin(format!(
                "JieLi SCSI command 0x{:02X} failed: status=0x{:02X}, host_status=0x{:04X}",
                cdb[1], hdr.status, hdr.host_status
            )));
        }

        if data_in.is_some() && hdr.resid != 0 {
            return Err(FlashError::Plugin(format!(
                "JieLi SCSI command 0x{:02X} short read: resid={} bytes",
                cdb[1], hdr.resid
            )));
        }

        Ok(())
    }

    #[cfg(target_os = "windows")]
    pub(crate) fn spti_transfer_raw(
        handle: *mut std::ffi::c_void,
        cdb: &[u8; 16],
        data_out: Option<&[u8]>,
        mut data_in: Option<&mut [u8]>,
        timeout: Duration,
    ) -> Result<(), FlashError> {
        let expected_in_len = data_in.as_ref().map_or(0u32, |inp| inp.len() as u32);
        let mut sws: SptiWithSense = unsafe { std::mem::zeroed() };
        sws.spti.length = std::mem::size_of::<ScsiPassThroughDirect>() as u16;
        sws.spti.cdb_length = 16;
        sws.spti.sense_info_length = sws.sense.len() as u8;
        sws.spti.sense_info_offset = std::mem::size_of::<ScsiPassThroughDirect>() as u32;
        sws.spti.timeout_value = timeout.as_secs().max(1).min(u32::MAX as u64) as u32;
        sws.spti.cdb.copy_from_slice(cdb);

        if let Some(out) = data_out {
            sws.spti.data_in = SCSI_IOCTL_DATA_OUT;
            sws.spti.data_transfer_length = out.len() as u32;
            sws.spti.data_buffer = out.as_ptr() as *mut std::ffi::c_void;
        } else if let Some(ref mut inp) = data_in {
            sws.spti.data_in = SCSI_IOCTL_DATA_IN;
            sws.spti.data_transfer_length = expected_in_len;
            sws.spti.data_buffer = inp.as_mut_ptr() as *mut std::ffi::c_void;
        } else {
            sws.spti.data_in = SCSI_IOCTL_DATA_UNSPECIFIED;
            sws.spti.data_transfer_length = 0;
            sws.spti.data_buffer = std::ptr::null_mut();
        }

        let mut bytes_returned = 0u32;
        let ret = unsafe {
            DeviceIoControl(
                handle,
                IOCTL_SCSI_PASS_THROUGH_DIRECT,
                &mut sws as *mut _ as *mut std::ffi::c_void,
                std::mem::size_of::<SptiWithSense>() as u32,
                &mut sws as *mut _ as *mut std::ffi::c_void,
                std::mem::size_of::<SptiWithSense>() as u32,
                &mut bytes_returned,
                std::ptr::null_mut(),
            )
        };

        if ret == 0 {
            return Err(FlashError::Plugin(format!(
                "DeviceIoControl IOCTL_SCSI_PASS_THROUGH_DIRECT failed: {}",
                std::io::Error::last_os_error()
            )));
        }

        if sws.spti.scsi_status != 0 {
            let sk = sws.sense[2] & 0x0F;
            let asc = sws.sense[12];
            let ascq = sws.sense[13];
            return Err(FlashError::Plugin(format!(
                "JieLi SCSI command {:02X} {:02X} failed: scsi_status=0x{:02X}, sense={:02X}/{:02X}/{:02X}",
                cdb[0], cdb[1], sws.spti.scsi_status, sk, asc, ascq
            )));
        }

        if expected_in_len > 0 && sws.spti.data_transfer_length != expected_in_len {
            return Err(FlashError::Plugin(format!(
                "JieLi SCSI command {:02X} {:02X} short read: expected {} bytes, got {}",
                cdb[0], cdb[1], expected_in_len, sws.spti.data_transfer_length
            )));
        }

        Ok(())
    }

    fn next_maskrom_rand_nonzero(&mut self) -> u8 {
        loop {
            let mut x = self.maskrom_rand_state;
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            self.maskrom_rand_state = x;
            let b = (x & 0xFF) as u8;
            if b != 0 {
                return b;
            }
        }
    }

    /// Send a 16-byte SCSI CDB frame with optional payload and receive response.
    pub fn send_cmd(
        &mut self,
        cdb: &[u8; 16],
        data_out: Option<&[u8]>,
        data_in: Option<&mut [u8]>,
        timeout: Duration,
    ) -> Result<(), FlashError> {
        self.send_cmd_at(cdb, data_out, data_in, timeout, 0)
    }

    /// Send a 16-byte SCSI CDB frame with explicit flash-offset seed for session crypto.
    pub fn send_cmd_at(
        &mut self,
        cdb: &[u8; 16],
        data_out: Option<&[u8]>,
        mut data_in: Option<&mut [u8]>,
        timeout: Duration,
        crypto_offset: u32,
    ) -> Result<(), FlashError> {
        let mut wire_cdb = *cdb;
        if self.encrypted_session {
            self.session_seq = self.session_seq.wrapping_add(1);
            encrypt_loader_cdb(&mut wire_cdb, self.session_seq);
        } else if self.is_uboot
            && matches!((cdb[0], cdb[1]), (0xFB, 0x06) | (0xFB, 0x08) | (0xFD, 0x07))
            && wire_cdb[15] == 0
        {
            wire_cdb[15] = self.next_maskrom_rand_nonzero();
        }

        let encrypted_out = if self.encrypted_session {
            data_out.map(|out| {
                let mut buf = out.to_vec();
                self.loader_crypto.encrypt(&mut buf, crypto_offset);
                buf
            })
        } else {
            None
        };
        let wire_out = encrypted_out.as_deref().or(data_out);

        let transfer_res = {
            #[cfg(target_os = "linux")]
            {
                Self::sg_io_transfer_raw(
                    &mut self.file,
                    &wire_cdb,
                    wire_out,
                    data_in.as_deref_mut(),
                    timeout,
                )
            }

            #[cfg(target_os = "windows")]
            {
                Self::spti_transfer_raw(
                    self.handle,
                    &wire_cdb,
                    wire_out,
                    data_in.as_deref_mut(),
                    timeout,
                )
            }

            #[cfg(not(any(target_os = "linux", target_os = "windows")))]
            {
                let _ = (wire_cdb, wire_out, &data_in, timeout);
                Err(FlashError::Plugin(
                    "Native USB SCSI transport is only supported on Linux and Windows.".into(),
                ))
            }
        };

        transfer_res?;

        if self.encrypted_session {
            if let Some(inp) = data_in {
                if matches!(self.loader_crypto, JlLoaderCrypto::None) {
                    decrypt_loader_response(inp);
                } else {
                    self.loader_crypto.decrypt(inp, crypto_offset);
                }
            }
        }

        Ok(())
    }
}

fn load_ram_loader(chip: JieliChip) -> Result<(Vec<u8>, bool), FlashError> {
    let payload = chip.ram_loader_payload()?;
    Ok((payload, false))
}

fn build_16bit_cdb(subcmd: u16, addr: u32, length: u16, crc: u16) -> [u8; 16] {
    let mut cdb = [0u8; 16];
    cdb[0] = ((subcmd >> 8) & 0xFF) as u8;
    cdb[1] = (subcmd & 0xFF) as u8;
    cdb[2] = ((addr >> 24) & 0xFF) as u8;
    cdb[3] = ((addr >> 16) & 0xFF) as u8;
    cdb[4] = ((addr >> 8) & 0xFF) as u8;
    cdb[5] = (addr & 0xFF) as u8;
    cdb[6] = ((length >> 8) & 0xFF) as u8;
    cdb[7] = (length & 0xFF) as u8;
    if subcmd == 0xFB06 || subcmd == 0xFB04 {
        cdb[8] = 0x00;
        cdb[9] = (crc & 0xFF) as u8;
        cdb[10] = ((crc >> 8) & 0xFF) as u8;
    }
    cdb
}

fn generate_host_rand8() -> [u8; 8] {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0x1234_5678_9ABC_DEF0);
    let pid = std::process::id() as u64;
    let mixed = nanos ^ pid.rotate_left(17) ^ 0xA5A5_5A5A_1357_2468;
    mixed.to_le_bytes()
}

fn perform_key_exchange(transport: &mut JlScsiTransport) -> Result<(), FlashError> {
    transport.encrypted_session = true;
    transport.loader_crypto = JlLoaderCrypto::None;

    let mut cdb_f500 = [0u8; 16];
    cdb_f500[0] = 0xF5;
    cdb_f500[1] = 0x00;
    let mut resp16 = [0u8; 16];
    transport.send_cmd(
        &cdb_f500,
        None,
        Some(&mut resp16),
        Duration::from_millis(3000),
    )?;
    log::info!("F5 00 decoded response: {:02X?}", resp16);

    let cipher_type = if resp16[0] == 0xF5 && resp16[1] == 0x00 {
        resp16[2]
    } else {
        resp16[2].max(1)
    };

    match cipher_type {
        1 => {
            log::info!("JieLi RAM loader session cipher: None");
            transport.loader_crypto = JlLoaderCrypto::None;
            Ok(())
        }
        other => {
            let host_rand = generate_host_rand8();
            let mut cdb_f501 = [0u8; 16];
            cdb_f501[0] = 0xF5;
            cdb_f501[1] = 0x01;
            cdb_f501[2..10].copy_from_slice(&host_rand);

            let mut resp256 = [0u8; 256];
            transport.send_cmd(
                &cdb_f501,
                None,
                Some(&mut resp256),
                Duration::from_millis(3000),
            )?;
            log::info!(
                "F5 01 decoded header={:02X?}, dev_rand={:02X?}",
                &resp256[..4],
                &resp256[0x80..0x88]
            );

            let mut key16 = [0u8; 16];
            key16[..8].copy_from_slice(&host_rand);
            key16[8..16].copy_from_slice(&resp256[0x80..0x88]);
            if other == 3 || other == 4 {
                transport.loader_crypto =
                    JlLoaderCrypto::XorSwap(Box::new(XorSwapCipher::new(&key16)));
                log::info!(
                    "JieLi RAM loader session cipher negotiated: XorSwap (type={})",
                    other
                );
            } else {
                transport.loader_crypto =
                    JlLoaderCrypto::Aes(Box::new(AesLoaderCipher::new(&key16)));
                log::info!(
                    "JieLi RAM loader session cipher negotiated: Aes (type={})",
                    other
                );
            }
            Ok(())
        }
    }
}

fn stage_ram_loader_if_needed(
    transport: &mut JlScsiTransport,
    chip_id: &str,
) -> Result<(), FlashError> {
    if !transport.is_uboot {
        if transport.is_ram_loader && matches!(transport.loader_crypto, JlLoaderCrypto::None) {
            perform_key_exchange(transport)?;
        }
        return Ok(());
    }

    let chip = JieliChip::from_hint(chip_id, &transport.product);
    let target_addr = chip.loader_boot_addr();
    let (loader_bytes, mengli) = load_ram_loader(chip)?;

    log::info!(
        "Target is in Mask ROM mode ({}). Staging RAM loader ({} bytes, mengli={}) at 0x{:08X}...",
        transport.product,
        loader_bytes.len(),
        mengli,
        target_addr
    );

    let block_size = 512usize;
    let mut offset = 0usize;

    while offset < loader_bytes.len() {
        let chunk_len = (loader_bytes.len() - offset).min(block_size);
        let mut block = loader_bytes[offset..offset + chunk_len].to_vec();

        if mengli {
            super::crypto::jl_crc_cipher(&mut block, 0xFFFFFFFF);
        }

        let addr = target_addr + offset as u32;
        let block_crc = crc16_ccitt(&block);
        let cdb = build_16bit_cdb(0xFB06, addr, chunk_len as u16, block_crc);

        transport.send_cmd(&cdb, Some(&block), None, Duration::from_millis(3000))?;
        offset += chunk_len;
    }

    log::info!("Executing RAM loader at 0x{:08X}...", target_addr);
    let cdb_jump = build_16bit_cdb(0xFB08, target_addr, 1, 0);
    let mut jump_resp = [0u8; 16];
    let _ = transport.send_cmd(
        &cdb_jump,
        None,
        Some(&mut jump_resp),
        Duration::from_millis(3000),
    );

    // The loaded RAM stub stays on the same USB SCSI handle with encrypted CDBs.
    transport.is_uboot = false;
    transport.is_ram_loader = true;
    transport.encrypted_session = true;
    transport.session_seq = 0;
    transport.loader_crypto = JlLoaderCrypto::None;

    // Poll INQUIRY or retry F5 00 briefly while RAM loader finishes starting on USB.
    sleep(Duration::from_millis(200));
    if let Err(err) = perform_key_exchange(transport) {
        log::info!(
            "RAM loader handshake on existing handle returned ({}); waiting for re-enumeration...",
            err
        );
        let cancel_reopen = AtomicBool::new(false);
        transport.reopen(Duration::from_secs(30), &cancel_reopen)?;
        transport.is_uboot = false;
        transport.is_ram_loader = true;
        transport.encrypted_session = true;
        transport.session_seq = 0;
        transport.loader_crypto = JlLoaderCrypto::None;
        perform_key_exchange(transport)?;
    }

    init_loader_flash(transport);
    log::info!("RAM loader active and session key exchanged, flash operations ready.");
    Ok(())
}

fn init_loader_flash(transport: &mut JlScsiTransport) {
    for sub in [0x83u8, 0x0A, 0x14, 0x84, 0x0A, 0x14] {
        let cdb = build_jieli_cdb(sub, 0, 0, 0);
        let mut resp = [0u8; 16];
        match transport.send_cmd(&cdb, None, Some(&mut resp), Duration::from_millis(2000)) {
            Ok(()) => log::debug!("Loader init FC {:02X} resp: {:02X?}", sub, resp),
            Err(e) => log::debug!("Loader init FC {:02X} err: {}", sub, e),
        }
    }
}

/// Execute native USB SCSI firmware flashing for JieLi devices.
pub fn run_scsi_flash(
    job: &FlashJob,
    cancel: &AtomicBool,
    progress: &dyn Fn(FlashEvent),
) -> Result<(), FlashError> {
    progress(FlashEvent::Phase {
        phase: FlashPhase::Connect,
    });
    let mut transport = JlScsiTransport::open(Duration::from_secs(60), cancel)?;
    stage_ram_loader_if_needed(&mut transport, &job.chip_id)?;

    let chip = JieliChip::from_hint(&job.chip_id, &transport.product);
    let reboot_delay_ms = chip.default_reboot_delay_ms();
    let prepared = super::firmware::load_and_prepare_job_segments(job, chip)?;
    let total_segs = prepared.len();

    for (idx, seg) in prepared.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            return Err(FlashError::Cancelled);
        }
        write_image_data(
            &mut transport,
            seg.start_addr,
            &seg.data,
            idx,
            total_segs,
            cancel,
            progress,
        )?;
    }

    progress(FlashEvent::Phase {
        phase: FlashPhase::Reboot,
    });
    let cdb = build_jieli_cdb(SC_RESET, reboot_delay_ms, 0, 0);
    let mut reset_resp = [0u8; 16];
    let _ = transport.send_cmd(
        &cdb,
        None,
        Some(&mut reset_resp),
        Duration::from_millis(1000),
    );
    progress(FlashEvent::Milestone {
        milestone: FlashMilestone::WriteComplete,
    });

    Ok(())
}

fn write_image_data(
    transport: &mut JlScsiTransport,
    start_addr: u32,
    data: &[u8],
    seg_idx: usize,
    total_segs: usize,
    cancel: &AtomicBool,
    progress: &dyn Fn(FlashEvent),
) -> Result<(), FlashError> {
    let total_len = data.len() as u32;
    if total_len == 0 {
        return Ok(());
    }

    // 1. Erase Phase
    progress(FlashEvent::Phase {
        phase: FlashPhase::Erase,
    });
    erase_range(transport, start_addr, total_len, cancel)?;

    // 2. Write Phase
    progress(FlashEvent::Phase {
        phase: FlashPhase::Write,
    });

    let mut offset = 0usize;
    let mut last_pct = 255u8;

    while offset < data.len() {
        if cancel.load(Ordering::Relaxed) {
            return Err(FlashError::Cancelled);
        }

        let chunk_len = (data.len() - offset).min(SCSI_CHUNK_SIZE);
        let chunk = &data[offset..offset + chunk_len];
        let current_addr = start_addr + offset as u32;

        let crc = crc16_ccitt(chunk);
        let cdb_fb = build_16bit_cdb(0xFB04, current_addr, chunk_len as u16, crc);
        transport.send_cmd_at(
            &cdb_fb,
            Some(chunk),
            None,
            Duration::from_millis(5000),
            current_addr,
        )?;

        offset += chunk_len;

        let seg_pct = ((offset as f32 / data.len() as f32) * 100.0) as u8;
        let overall_pct = ((seg_idx as u32 * 100 + seg_pct as u32) / total_segs as u32) as u8;

        if overall_pct != last_pct {
            last_pct = overall_pct;
            progress(FlashEvent::Percent {
                value: overall_pct.min(100),
            });
        }
    }

    // 3. Verify Phase (readback via 0xFD05 + XorSwap decrypt)
    progress(FlashEvent::Phase {
        phase: FlashPhase::Verify,
    });

    let mut read_offset = 0usize;
    let mut read_buf = vec![0u8; SCSI_CHUNK_SIZE];
    while read_offset < data.len() {
        if cancel.load(Ordering::Relaxed) {
            return Err(FlashError::Cancelled);
        }
        let read_len = (data.len() - read_offset).min(SCSI_CHUNK_SIZE);
        let current_addr = start_addr + read_offset as u32;
        let cdb_read = build_16bit_cdb(0xFD05, current_addr, read_len as u16, 0);
        transport.send_cmd_at(
            &cdb_read,
            None,
            Some(&mut read_buf[..read_len]),
            Duration::from_millis(5000),
            current_addr,
        )?;
        if read_buf[..read_len] != data[read_offset..read_offset + read_len] {
            return Err(FlashError::Plugin(format!(
                "JieLi flash verification mismatch at 0x{:08X}",
                current_addr
            )));
        }
        read_offset += read_len;
    }

    Ok(())
}

fn erase_range(
    transport: &mut JlScsiTransport,
    start_addr: u32,
    length: u32,
    cancel: &AtomicBool,
) -> Result<(), FlashError> {
    let mut current = start_addr;
    let end = start_addr.saturating_add(length);

    while current < end {
        if cancel.load(Ordering::Relaxed) {
            return Err(FlashError::Cancelled);
        }

        let remaining = end - current;
        let mut resp = [0u8; 16];
        if current.is_multiple_of(BLOCK_SIZE) && remaining >= BLOCK_SIZE {
            let cdb_fb = build_16bit_cdb(0xFB00, current, 0, 0);
            transport.send_cmd(&cdb_fb, None, Some(&mut resp), Duration::from_millis(5000))?;
            current += BLOCK_SIZE;
        } else {
            let cdb_fb = build_16bit_cdb(0xFB01, current, 0, 0);
            transport.send_cmd(&cdb_fb, None, Some(&mut resp), Duration::from_millis(5000))?;
            current += SECTOR_SIZE;
        }
    }

    Ok(())
}

/// Execute native USB SCSI flash range erase for JieLi devices.
pub fn run_scsi_erase(
    job: &FlashJob,
    cancel: &AtomicBool,
    progress: &dyn Fn(FlashEvent),
) -> Result<(), FlashError> {
    progress(FlashEvent::Phase {
        phase: FlashPhase::Connect,
    });
    let mut transport = JlScsiTransport::open(Duration::from_secs(60), cancel)?;
    stage_ram_loader_if_needed(&mut transport, &job.chip_id)?;

    let start_addr = parse_hex_u32(job.erase_start_hex.as_deref(), 0x00000000)?;
    let end_addr = parse_hex_u32(job.erase_end_hex.as_deref(), start_addr + 0x00200000)?;
    let len = end_addr.saturating_sub(start_addr);

    progress(FlashEvent::Phase {
        phase: FlashPhase::Erase,
    });
    erase_range(&mut transport, start_addr, len, cancel)?;

    progress(FlashEvent::Milestone {
        milestone: FlashMilestone::EraseComplete,
    });
    Ok(())
}

/// Execute native USB SCSI flash read for JieLi devices.
pub fn run_scsi_read(
    job: &FlashJob,
    cancel: &AtomicBool,
    progress: &dyn Fn(FlashEvent),
) -> Result<(), FlashError> {
    let read_path = job
        .read_file_path
        .as_deref()
        .ok_or_else(|| FlashError::Plugin("JieLi read requires output file (-f)".into()))?;

    progress(FlashEvent::Phase {
        phase: FlashPhase::Connect,
    });
    let mut transport = JlScsiTransport::open(Duration::from_secs(60), cancel)?;
    stage_ram_loader_if_needed(&mut transport, &job.chip_id)?;

    let start_addr = parse_hex_u32(job.read_start_hex.as_deref(), 0x00000000)?;
    let end_addr = parse_hex_u32(job.read_end_hex.as_deref(), start_addr + 0x00200000)?;
    let total_len = end_addr.saturating_sub(start_addr);

    progress(FlashEvent::Phase {
        phase: FlashPhase::ReadFlashId,
    });

    let mut out_file = File::create(read_path).map_err(|e| {
        FlashError::Plugin(format!(
            "failed to create read output file {}: {}",
            read_path, e
        ))
    })?;

    let mut offset = 0u32;
    let mut buf = vec![0u8; SCSI_CHUNK_SIZE];

    while offset < total_len {
        if cancel.load(Ordering::Relaxed) {
            return Err(FlashError::Cancelled);
        }

        let chunk_len = (total_len - offset).min(SCSI_CHUNK_SIZE as u32);
        let addr = start_addr + offset;
        let cdb = build_16bit_cdb(0xFD05, addr, chunk_len as u16, 0);

        transport.send_cmd_at(
            &cdb,
            None,
            Some(&mut buf[..chunk_len as usize]),
            Duration::from_millis(5000),
            addr,
        )?;

        out_file
            .write_all(&buf[..chunk_len as usize])
            .map_err(|e| FlashError::Plugin(format!("failed to write read output file: {}", e)))?;

        offset += chunk_len;
        let pct = ((offset as f32 / total_len as f32) * 100.0) as u8;
        progress(FlashEvent::Percent { value: pct });
    }

    Ok(())
}

/// PI32v2 soft-reset machine-code stub (`JL_CLOCK->PWR_CON |= (1 << 4); while (1);`)
/// uploaded to Mask ROM RAM via SCSI `0xFB06` and executed via `0xFB08`.
fn jieli_soft_reset_stub(is_wl83: bool) -> (u32, [u8; 512]) {
    let mut block = [0xFFu8; 512];
    if is_wl83 {
        // r0 = 0xfe0404; [r0+0] |= 0x10; goto -2
        let code = [
            0xC0, 0xFF, 0x04, 0x04, 0xFE, 0x00, 0x00, 0xEF, 0x10, 0x00, 0xF7, 0x9F,
        ];
        block[..code.len()].copy_from_slice(&code);
        (0x0010_3000, block)
    } else {
        // r0 = 0x10000; [r0+0] |= 0x10; goto -2
        let code = [0x60, 0xE0, 0x80, 0x0B, 0x00, 0xEF, 0x10, 0x00, 0xF7, 0x9F];
        block[..code.len()].copy_from_slice(&code);
        (0x01C0_2000, block)
    }
}

/// Execute native USB SCSI soft reset for JieLi devices.
pub fn run_scsi_reset(delay_ms: u32) -> Result<(), FlashError> {
    let cancel = AtomicBool::new(false);
    let mut transport = JlScsiTransport::open(Duration::from_secs(15), &cancel)?;

    if !transport.is_uboot {
        if transport.is_ram_loader && matches!(transport.loader_crypto, JlLoaderCrypto::None) {
            perform_key_exchange(&mut transport)?;
        }
        let cdb = build_jieli_cdb(SC_RESET, delay_ms, 0, 0);
        let mut resp = [0u8; 16];
        let _ = transport.send_cmd(&cdb, None, Some(&mut resp), Duration::from_millis(1000));
        return Ok(());
    }

    let ident_upper = transport.product.to_ascii_uppercase();
    let is_wl83 = ident_upper.contains("83") || ident_upper.contains("792");
    let (target_addr, block) = jieli_soft_reset_stub(is_wl83);
    let block_crc = crc16_ccitt(&block);
    let cdb_write = build_16bit_cdb(0xFB06, target_addr, block.len() as u16, block_crc);
    transport.send_cmd(&cdb_write, Some(&block), None, Duration::from_millis(3000))?;

    log::info!(
        "Executing JieLi USB soft-reset stub at 0x{:08X} ({})...",
        target_addr,
        transport.product
    );
    let cdb_jump = build_16bit_cdb(0xFB08, target_addr, 1, 0);
    let mut jump_resp = [0u8; 16];
    let _ = transport.send_cmd(
        &cdb_jump,
        None,
        Some(&mut jump_resp),
        Duration::from_millis(1500),
    );
    drop(transport);

    // Wait briefly to confirm Mask ROM exited and didn't loop back into UBOOT.
    sleep(Duration::from_millis(1200));
    if let Ok(post) = JlScsiTransport::open_probe_only(Duration::from_secs(4), &cancel) {
        if post.is_uboot {
            return Err(FlashError::Plugin(format!(
                "JieLi device on {} ({}) re-entered Mask ROM UBOOT instead of booting the application",
                post.node_path, post.product
            )));
        }
        log::info!(
            "Verified JieLi device rebooted into application mode on {} ({})",
            post.node_path,
            post.product
        );
    }

    Ok(())
}

/// Query JieLi chip model and Flash UUID over native USB SCSI.
pub fn run_scsi_probe() -> Result<String, FlashError> {
    let cancel = AtomicBool::new(false);
    let mut transport = JlScsiTransport::open_probe_only(Duration::from_secs(60), &cancel)?;

    if transport.product.contains("UDISK") || transport.product.contains("Application Mode") {
        let mut out = format!("[*] Chip Model: {}\n", transport.product);
        out.push_str(&format!("[*] USB Device Node: {}\n", transport.node_path));
        let chip_hint = if transport.product.to_uppercase().contains("83")
            || transport.product.to_uppercase().contains("792")
        {
            "wl83"
        } else {
            "wl82"
        };
        out.push_str(&format!(
            "[*] Status: Ready for zero-boot USB flashing ('tyutool write -d {} -f <firmware.bin>')\n",
            chip_hint
        ));
        return Ok(out);
    }

    if transport.is_uboot {
        let mut out = format!("[*] Chip Model: {}\n", transport.product);
        out.push_str(&format!("[*] USB Device Node: {}\n", transport.node_path));
        out.push_str("[*] Status: Ready for flashing (In JieLi UBOOT Download Mode)\n");
        return Ok(out);
    }

    if transport.is_ram_loader && matches!(transport.loader_crypto, JlLoaderCrypto::None) {
        perform_key_exchange(&mut transport)?;
    }

    let chip_name = if transport.product.is_empty() || transport.product.contains("Device") {
        let cdb_chip = build_jieli_cdb(SC_PROBE_CHIP, 0, 16, 0);
        let mut chip_buf = [0u8; 16];
        if transport
            .send_cmd(
                &cdb_chip,
                None,
                Some(&mut chip_buf),
                Duration::from_millis(1000),
            )
            .is_ok()
        {
            String::from_utf8_lossy(&chip_buf)
                .trim_matches('\0')
                .trim()
                .to_string()
        } else {
            transport.product.clone()
        }
    } else {
        transport.product.clone()
    };

    // Query Flash UUID (0x84)
    let cdb_uuid = build_jieli_cdb(SC_PROBE_FLASH_ID, 0, 16, 0);
    let mut uuid_buf = [0u8; 16];
    let flash_uuid = if transport
        .send_cmd(
            &cdb_uuid,
            None,
            Some(&mut uuid_buf),
            Duration::from_millis(1000),
        )
        .is_ok()
    {
        uuid_buf
            .iter()
            .map(|b| format!("{:02X}", b))
            .collect::<String>()
    } else {
        "".to_string()
    };

    let mut out = format!("[*] Chip Model: {}\n", chip_name);
    if !flash_uuid.is_empty() {
        out.push_str(&format!("[*] Flash UUID: {}\n", flash_uuid));
    }

    Ok(out)
}

/// Fast non-destructive check for a connected JieLi USB Mass Storage (SCSI BOT)
/// device. Returns `(canonical_ui_chip_id, detail)` in under ~250 ms without
/// blocking for user plug-in or triggering a soft jump.
pub(crate) fn probe_jieli_chip_fast() -> Option<(String, String)> {
    let cancel = AtomicBool::new(false);
    let mut transport =
        JlScsiTransport::open_probe_only(Duration::from_millis(250), &cancel).ok()?;

    let mut label = transport.product.clone();
    if (label.is_empty() || label.contains("Device")) && !transport.is_uboot {
        let cdb_chip = build_jieli_cdb(SC_PROBE_CHIP, 0, 16, 0);
        let mut chip_buf = [0u8; 16];
        if transport
            .send_cmd(
                &cdb_chip,
                None,
                Some(&mut chip_buf),
                Duration::from_millis(250),
            )
            .is_ok()
        {
            let probed = String::from_utf8_lossy(&chip_buf)
                .trim_matches('\0')
                .trim()
                .to_string();
            if !probed.is_empty() {
                label = probed;
            }
        }
    }

    let chip_id = match JieliChip::from_hint("", &label) {
        JieliChip::Wl83 => "jieli-wl83",
        JieliChip::Wl82 => "jieli-wl82",
    };
    let detail = if label.is_empty() {
        transport.node_path
    } else {
        label
    };
    Some((chip_id.to_string(), detail))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constants_and_scsi_chunks() {
        assert_eq!(SCSI_CHUNK_SIZE, 4096);
        assert_eq!(SECTOR_SIZE, 4096);
        assert_eq!(BLOCK_SIZE, 65536);
    }

    #[test]
    fn build_16bit_cdb_maskrom_and_loader_formats() {
        // Mask ROM FB06: zero-padded, LE CRC16 in bytes 9..11, zero tail 11..16
        let cdb_fb06 = build_16bit_cdb(0xFB06, 0x0010_3000, 512, 0x3AC3);
        assert_eq!(
            cdb_fb06,
            [
                0xFB, 0x06, 0x00, 0x10, 0x30, 0x00, 0x02, 0x00, 0x00, 0xC3, 0x3A, 0x00, 0x00, 0x00,
                0x00, 0x00
            ]
        );

        // Loader FB08 jump: length=1 at bytes 6..8, zero CRC
        let cdb_fb08 = build_16bit_cdb(0xFB08, 0x0010_3000, 1, 0);
        assert_eq!(
            cdb_fb08,
            [
                0xFB, 0x08, 0x00, 0x10, 0x30, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
                0x00, 0x00
            ]
        );

        // Reset SC_RESET (0xFC 0x0C): delay_ms in addr -> cdb[5]
        let cdb_reset = build_jieli_cdb(SC_RESET, 50, 0, 0);
        assert_eq!(
            cdb_reset[..10],
            [0xFC, 0x0C, 0x00, 0x00, 0x00, 0x32, 0x00, 0x00, 0x00, 0x00]
        );
    }

    #[test]
    fn soft_reset_stub_addresses_and_opcodes() {
        let (addr82, blk82) = jieli_soft_reset_stub(false);
        assert_eq!(addr82, 0x01C0_2000);
        assert_eq!(
            &blk82[..10],
            &[0x60, 0xE0, 0x80, 0x0B, 0x00, 0xEF, 0x10, 0x00, 0xF7, 0x9F]
        );
        assert!(blk82[10..].iter().all(|&b| b == 0xFF));

        let (addr83, blk83) = jieli_soft_reset_stub(true);
        assert_eq!(addr83, 0x0010_3000);
        assert_eq!(
            &blk83[..12],
            &[0xC0, 0xFF, 0x04, 0x04, 0xFE, 0x00, 0x00, 0xEF, 0x10, 0x00, 0xF7, 0x9F]
        );
        assert!(blk83[12..].iter().all(|&b| b == 0xFF));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn sg_io_hdr_size_matches_c_abi() {
        assert_eq!(std::mem::size_of::<SgIoHdr>(), 88);
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn spti_struct_size_and_offsets() {
        assert_eq!(std::mem::size_of::<ScsiPassThroughDirect>(), 56);
        let dummy: ScsiPassThroughDirect = unsafe { std::mem::zeroed() };
        let base = &dummy as *const _ as usize;
        assert_eq!(&dummy.data_transfer_length as *const _ as usize - base, 12);
        assert_eq!(&dummy.timeout_value as *const _ as usize - base, 16);
        assert_eq!(&dummy.data_buffer as *const _ as usize - base, 24);
        assert_eq!(&dummy.sense_info_offset as *const _ as usize - base, 32);
        assert_eq!(&dummy.cdb as *const _ as usize - base, 36);
        assert_eq!(std::mem::size_of::<SptiWithSense>(), 88);
    }
}
