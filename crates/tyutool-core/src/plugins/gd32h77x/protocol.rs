use super::error;
use crate::error::FlashError;
use rusb::{DeviceHandle, GlobalContext};
use std::{
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};

const TIMEOUT: Duration = Duration::from_secs(5);
const DATA_BLOCKS_PER_WINDOW: usize = u16::MAX as usize - 1;

fn lock_device(directory: &std::path::Path, path: &str) -> Result<std::fs::File, FlashError> {
    std::fs::create_dir_all(directory)?;
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(directory.join(format!("gd32h77x-{path}.lock")))?;
    lock.try_lock().map_err(|e| {
        error(format!(
            "DFU device {path} is busy or cannot be locked: {e}"
        ))
    })?;
    Ok(lock)
}

pub(super) struct Dfu<'a> {
    handle: DeviceHandle<GlobalContext>,
    // Keep the shared process lock until after the USB handle has been closed.
    _device_lock: std::fs::File,
    interface: u16,
    block_size: usize,
    cancel: &'a AtomicBool,
}

impl<'a> Dfu<'a> {
    pub fn open(selector: &str, cancel: &'a AtomicBool) -> Result<Self, FlashError> {
        let devices = rusb::devices().map_err(error)?;
        let mut candidates = Vec::new();
        for device in devices.iter() {
            let descriptor = device.device_descriptor().map_err(error)?;
            if descriptor.vendor_id() != 0x28e9 || descriptor.product_id() != 0x0189 {
                continue;
            }
            let ports = device.port_numbers().map_err(error)?;
            let path = format!(
                "{}-{}",
                device.bus_number(),
                ports
                    .iter()
                    .map(u8::to_string)
                    .collect::<Vec<_>>()
                    .join(".")
            );
            if !selector.is_empty() && selector != "auto" && selector != path {
                continue;
            }
            candidates.push((device, path));
        }
        if candidates.len() != 1 {
            return Err(error(format!("found {} matching DFU devices. Connect one GD32H77EIW board in BOOT mode, or select its USB bus path with --port", candidates.len())));
        }
        let (device, path) = candidates.remove(0);
        let lock_dir = crate::paths::temp_dir(crate::paths::SHARED_ID).join("usb-locks");
        let device_lock = lock_device(&lock_dir, &path)?;
        let config = device.config_descriptor(0).map_err(error)?;
        let handle = device.open().map_err(|e| {
            error(format!(
                "cannot open USB device ({e}). On Windows bind GD32-USB_DFU to WinUSB"
            ))
        })?;
        for interface in config.interfaces() {
            for alt in interface.descriptors() {
                if (
                    alt.class_code(),
                    alt.sub_class_code(),
                    alt.protocol_code(),
                    alt.setting_number(),
                ) != (0xfe, 1, 2, 0)
                {
                    continue;
                }
                let mut extra = alt.extra();
                while extra.len() >= 2 {
                    let length = usize::from(extra[0]);
                    if length < 2 || length > extra.len() {
                        return Err(error("invalid USB functional descriptor"));
                    }
                    if extra[1] == 0x21 && length >= 9 {
                        let version = u16::from_le_bytes([extra[7], extra[8]]);
                        let size = usize::from(u16::from_le_bytes([extra[5], extra[6]]));
                        let name = handle
                            .read_string_descriptor_ascii(
                                alt.description_string_index()
                                    .ok_or_else(|| error("missing flash interface name"))?,
                            )
                            .map_err(error)?;
                        if version != 0x011a
                            || extra[2] & 3 != 3
                            || size == 0
                            || !name.starts_with("@InternalFlash /0x08000000/")
                        {
                            return Err(error("unsupported DfuSe interface"));
                        }
                        if handle.active_configuration().map_err(error)? != config.number() {
                            handle
                                .set_active_configuration(config.number())
                                .map_err(error)?;
                        }
                        handle
                            .claim_interface(alt.interface_number())
                            .map_err(error)?;
                        handle
                            .set_alternate_setting(alt.interface_number(), 0)
                            .map_err(error)?;
                        return Ok(Self {
                            handle,
                            _device_lock: device_lock,
                            interface: u16::from(alt.interface_number()),
                            block_size: size,
                            cancel,
                        });
                    }
                    extra = &extra[length..];
                }
            }
        }
        Err(error("no compatible ROM DFU interface"))
    }

    fn check(&self) -> Result<(), FlashError> {
        if self.cancel.load(Ordering::Relaxed) {
            Err(FlashError::Cancelled)
        } else {
            Ok(())
        }
    }

    fn out(&self, request: u8, block: u16, data: &[u8]) -> Result<(), FlashError> {
        self.check()?;
        let count = self
            .handle
            .write_control(0x21, request, block, self.interface, data, TIMEOUT)
            .map_err(error)?;
        if count != data.len() {
            return Err(error("short USB write"));
        }
        Ok(())
    }

    fn input(&self, request: u8, block: u16, data: &mut [u8]) -> Result<(), FlashError> {
        self.check()?;
        let count = self
            .handle
            .read_control(0xa1, request, block, self.interface, data, TIMEOUT)
            .map_err(error)?;
        if count != data.len() {
            return Err(error("short USB read"));
        }
        Ok(())
    }

    fn wait(&self, download: bool, recover: bool) -> Result<(), FlashError> {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let mut status = [0; 6];
            self.input(3, 0, &mut status)?;
            let state = status[4];
            if recover && (status[0] != 0 || state == 10) {
                self.out(4, 0, &[])?;
            } else if status[0] != 0 {
                return Err(error(format!("DFU status {}", status[0])));
            } else if state == if download { 5 } else { 2 } {
                return Ok(());
            } else if !download && (state == 5 || state == 9) {
                self.out(6, 0, &[])?;
            } else if !matches!(state, 3 | 4 | 6 | 7) {
                return Err(error(format!("unexpected DFU state {state}")));
            }
            if Instant::now() >= deadline {
                return Err(error("DFU operation timed out"));
            }
            let delay = u32::from_le_bytes([status[1], status[2], status[3], 0]).max(1);
            let wake = Instant::now() + Duration::from_millis(u64::from(delay));
            while Instant::now() < wake {
                self.check()?;
                if Instant::now() >= deadline {
                    return Err(error("DFU operation timed out"));
                }
                thread::sleep(
                    wake.saturating_duration_since(Instant::now())
                        .min(Duration::from_millis(20)),
                );
            }
        }
    }

    pub fn settle(&self) -> Result<(), FlashError> {
        self.wait(false, true)
    }

    fn special(&self, command: u8, address: u32) -> Result<(), FlashError> {
        self.settle()?;
        let mut bytes = vec![command];
        bytes.extend_from_slice(&address.to_le_bytes());
        self.out(1, 0, &bytes)?;
        self.wait(true, false)
    }

    pub fn erase_range(
        &self,
        address: u32,
        size: usize,
        sector: usize,
        progress: &dyn Fn(usize),
    ) -> Result<(), FlashError> {
        for offset in (0..size).step_by(sector) {
            self.special(0x41, address + offset as u32)?;
            progress((offset + sector).min(size));
        }
        Ok(())
    }

    pub fn write(
        &self,
        address: u32,
        data: &[u8],
        progress: &dyn Fn(usize),
    ) -> Result<(), FlashError> {
        let window_size = self.block_size * DATA_BLOCKS_PER_WINDOW;
        let mut done = 0;
        for window in data.chunks(window_size) {
            self.special(0x21, address + done as u32)?;
            for (index, chunk) in window.chunks(self.block_size).enumerate() {
                let mut block = index as u16 + 2;
                // Some ROMs use the current transfer length when calculating offsets.
                if chunk.len() < self.block_size {
                    self.special(0x21, address + done as u32)?;
                    block = 2;
                }
                self.out(1, block, chunk)?;
                self.wait(true, false)?;
                done += chunk.len();
                progress(done);
            }
        }
        Ok(())
    }

    pub fn read(&self, address: u32, size: usize) -> Result<Vec<u8>, FlashError> {
        let mut bytes = vec![0; size];
        let window_size = self.block_size * DATA_BLOCKS_PER_WINDOW;
        let mut done = 0;
        for window in bytes.chunks_mut(window_size) {
            self.special(0x21, address + done as u32)?;
            self.out(6, 0, &[])?;
            self.wait(false, false)?;
            for (index, chunk) in window.chunks_mut(self.block_size).enumerate() {
                let mut block = index as u16 + 2;
                if chunk.len() < self.block_size {
                    self.special(0x21, address + done as u32)?;
                    self.out(6, 0, &[])?;
                    self.wait(false, false)?;
                    block = 2;
                }
                self.input(2, block, chunk)?;
                done += chunk.len();
            }
        }
        Ok(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_lock_rejects_a_second_handle_and_releases_on_drop() {
        let directory = tempfile::tempdir().expect("isolated lock directory");
        let lock = lock_device(directory.path(), "test-device").expect("first lock");
        assert!(lock_device(directory.path(), "test-device").is_err());
        assert!(lock_device(directory.path(), "another-device").is_ok());
        drop(lock);
        assert!(lock_device(directory.path(), "test-device").is_ok());
    }
}
