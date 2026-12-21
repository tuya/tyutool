use super::error;
use crate::error::FlashError;
use rusb::{DeviceHandle, GlobalContext};
use std::{
    cell::Cell,
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};

const TIMEOUT: Duration = Duration::from_secs(5);
const DATA_BLOCKS_PER_WINDOW: usize = u16::MAX as usize - 1;

trait WriteTarget {
    fn check(&self) -> Result<(), FlashError>;
    fn address(&self, address: u32) -> Result<(), FlashError>;
    fn block(&self, block: u16, data: &[u8]) -> Result<(), FlashError>;
}

// The caller must erase and later verify the complete range. Skipping 0xff is
// allowed only for model regions verified to erase to 0xff, not ROM CNVM (0x00).
// Always restart the address/block pair after a hole.
fn program_erased(
    target: &impl WriteTarget,
    block_size: usize,
    address: u32,
    data: &[u8],
    skip_erased_ff: bool,
    progress: &dyn Fn(usize),
) -> Result<usize, FlashError> {
    if block_size == 0 || data.len() as u64 + u64::from(address) > u64::from(u32::MAX) + 1 {
        return Err(error("invalid DFU write range or block size"));
    }
    let mut done = 0;
    let mut skipped = 0;
    let mut block = 2u32;
    let mut needs_address = true;
    for chunk in data.chunks(block_size) {
        target.check()?;
        if skip_erased_ff && chunk.iter().all(|byte| *byte == 0xff) {
            skipped += chunk.len();
            needs_address = true;
        } else {
            if needs_address || block > u32::from(u16::MAX) || chunk.len() < block_size {
                target.address(address + done as u32)?;
                block = 2;
                needs_address = false;
            }
            target.block(block as u16, chunk)?;
            block += 1;
        }
        done += chunk.len();
        progress(done);
    }
    Ok(skipped)
}

#[derive(Clone, Copy, Default)]
struct Metrics {
    usb_time: Duration,
    status_time: Duration,
    status_requests: u64,
    data_out_requests: u64,
    data_in_requests: u64,
    control_requests: u64,
    sleep_requested: Duration,
    sleep_actual: Duration,
}

struct Measurement<'a> {
    metrics: &'a Cell<Metrics>,
    before: Metrics,
    started: Instant,
    operation: &'static str,
    address: u32,
    bytes: usize,
    completed: bool,
}

impl Drop for Measurement<'_> {
    fn drop(&mut self) {
        let after = self.metrics.get();
        let usb = after.usb_time - self.before.usb_time;
        let sleep = after.sleep_actual - self.before.sleep_actual;
        let requested = after.sleep_requested - self.before.sleep_requested;
        log::info!(
            "[gd32h77x DFU timing] operation={} address=0x{:08X} bytes={} completed={} elapsed_ms={} usb_ms={} status_ms={} status_requests={} data_out_requests={} data_in_requests={} control_requests={} sleep_requested_ms={} sleep_actual_ms={} sleep_overrun_ms={} other_ms={}",
            self.operation, self.address, self.bytes, self.completed,
            self.started.elapsed().as_millis(), usb.as_millis(),
            (after.status_time - self.before.status_time).as_millis(),
            after.status_requests - self.before.status_requests,
            after.data_out_requests - self.before.data_out_requests,
            after.data_in_requests - self.before.data_in_requests,
            after.control_requests - self.before.control_requests,
            requested.as_millis(), sleep.as_millis(),
            sleep.saturating_sub(requested).as_millis(),
            self.started.elapsed().saturating_sub(usb + sleep).as_millis(),
        );
    }
}

fn wait_for_state(
    download: bool,
    recover: bool,
    early_poll: bool,
    mut status: impl FnMut() -> Result<[u8; 6], FlashError>,
    mut request: impl FnMut(u8) -> Result<(), FlashError>,
    mut pause: impl FnMut(Duration) -> Result<(), FlashError>,
) -> Result<(), FlashError> {
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut first = true;
    loop {
        if Instant::now() >= deadline {
            return Err(error("DFU operation timed out"));
        }
        let status = status()?;
        let state = status[4];
        if recover && (status[0] != 0 || state == 10) {
            request(4)?;
            continue;
        } else if status[0] != 0 {
            return Err(error(format!("DFU status {}", status[0])));
        } else if state == if download { 5 } else { 2 } {
            return Ok(());
        } else if !download && (state == 5 || state == 9) {
            request(6)?;
            // ABORT changes the state to dfuIDLE. The previous response's
            // bwPollTimeout is not a delay for this new state (DFU 1.1 A.2).
            continue;
        } else if !matches!(state, 3 | 4 | 6 | 7) {
            return Err(error(format!("unexpected DFU state {state}")));
        }
        let delay = u32::from_le_bytes([status[1], status[2], status[3], 0]);
        // GD32H77EIW ROM reports fixed delays even for an address change.
        // Probe once, then respect any further BUSY responses in full.
        if std::mem::take(&mut first)
            && early_poll
            && download
            && state == 4
            && matches!(delay, 60 | 80)
        {
            continue;
        }
        if delay != 0 {
            pause(
                Duration::from_millis(u64::from(delay))
                    .min(deadline.saturating_duration_since(Instant::now())),
            )?;
        }
    }
}

pub(super) fn lock_device(
    directory: &std::path::Path,
    path: &str,
) -> Result<std::fs::File, FlashError> {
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
    metrics: Cell<Metrics>,
    download_ready: Cell<bool>,
    early_poll: bool,
}

impl WriteTarget for Dfu<'_> {
    fn check(&self) -> Result<(), FlashError> {
        Dfu::check(self)
    }
    fn address(&self, address: u32) -> Result<(), FlashError> {
        self.special(0x21, address)
    }
    fn block(&self, block: u16, data: &[u8]) -> Result<(), FlashError> {
        self.out(1, block, data)?;
        self.wait(true, false)
    }
}

impl<'a> Dfu<'a> {
    pub fn open(selector: &str, target: &str, cancel: &'a AtomicBool) -> Result<Self, FlashError> {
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
            return Err(error(format!("found {} matching DFU devices. Connect one GD32H77X board in BOOT mode, or select its USB bus path with --port", candidates.len())));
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
                        let early_poll = target == "GD32H77EIW"
                            && size == 2048
                            && std::env::var("TYUTOOL_GD32_DFU_POLL").as_deref() != Ok("standard");
                        log::info!("[gd32h77x DFU] target={target} block_size={size} early_poll={early_poll}");
                        return Ok(Self {
                            handle,
                            _device_lock: device_lock,
                            interface: u16::from(alt.interface_number()),
                            block_size: size,
                            cancel,
                            metrics: Cell::new(Metrics::default()),
                            download_ready: Cell::new(false),
                            early_poll,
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
        self.download_ready.set(false);
        let started = Instant::now();
        let result = self
            .handle
            .write_control(0x21, request, block, self.interface, data, TIMEOUT);
        let mut metrics = self.metrics.get();
        metrics.usb_time += started.elapsed();
        if request == 1 && block >= 2 {
            metrics.data_out_requests += 1;
        } else {
            metrics.control_requests += 1;
        }
        self.metrics.set(metrics);
        let count = result.map_err(error)?;
        if count != data.len() {
            return Err(error("short USB write"));
        }
        Ok(())
    }

    fn input(&self, request: u8, block: u16, data: &mut [u8]) -> Result<(), FlashError> {
        self.check()?;
        self.download_ready.set(false);
        let started = Instant::now();
        let result = self
            .handle
            .read_control(0xa1, request, block, self.interface, data, TIMEOUT);
        let elapsed = started.elapsed();
        let mut metrics = self.metrics.get();
        metrics.usb_time += elapsed;
        if request == 3 {
            metrics.status_requests += 1;
            metrics.status_time += elapsed;
        } else if request == 2 && block >= 2 {
            metrics.data_in_requests += 1;
        } else {
            metrics.control_requests += 1;
        }
        self.metrics.set(metrics);
        let count = result.map_err(error)?;
        if count != data.len() {
            return Err(error("short USB read"));
        }
        if request == 3 && data.len() == 6 && data[0] == 0 && matches!(data[4], 2 | 5) {
            self.download_ready.set(true);
        }
        Ok(())
    }

    fn wait(&self, download: bool, recover: bool) -> Result<(), FlashError> {
        wait_for_state(
            download,
            recover,
            self.early_poll,
            || {
                let mut status = [0; 6];
                self.input(3, 0, &mut status)?;
                Ok(status)
            },
            |request| self.out(request, 0, &[]),
            |delay| {
                let started = Instant::now();
                let result = (|| {
                    let wake = started + delay;
                    while Instant::now() < wake {
                        self.check()?;
                        thread::sleep(
                            wake.saturating_duration_since(Instant::now())
                                .min(Duration::from_millis(20)),
                        );
                    }
                    self.check()
                })();
                let mut metrics = self.metrics.get();
                metrics.sleep_requested += delay;
                metrics.sleep_actual += started.elapsed();
                self.metrics.set(metrics);
                result
            },
        )
    }

    pub fn settle(&self) -> Result<(), FlashError> {
        self.wait(false, true)
    }

    fn measure(&self, operation: &'static str, address: u32, bytes: usize) -> Measurement<'_> {
        Measurement {
            metrics: &self.metrics,
            before: self.metrics.get(),
            started: Instant::now(),
            operation,
            address,
            bytes,
            completed: false,
        }
    }

    fn special(&self, command: u8, address: u32) -> Result<(), FlashError> {
        // DFU 1.1 A.2.3/A.2.6 accepts the next DNLOAD in either idle state.
        // Reuse only a successful GETSTATUS result; every subsequent request
        // invalidates it. Uploads and failed requests require settling again.
        if !self.download_ready.get() {
            self.settle()?;
        }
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
        let mut measurement = self.measure("erase", address, size);
        for offset in (0..size).step_by(sector) {
            self.special(0x41, address + offset as u32)?;
            progress((offset + sector).min(size));
        }
        measurement.completed = true;
        Ok(())
    }

    pub fn write_erased(
        &self,
        address: u32,
        data: &[u8],
        skip_erased_ff: bool,
        progress: &dyn Fn(usize),
    ) -> Result<(), FlashError> {
        let mut measurement = self.measure("write", address, data.len());
        let skipped = program_erased(
            self,
            self.block_size,
            address,
            data,
            skip_erased_ff,
            progress,
        )?;
        log::info!("[gd32h77x DFU] erased-range write address=0x{address:08X} bytes={} skipped_ff_bytes={skipped}", data.len());
        measurement.completed = true;
        Ok(())
    }

    pub fn read(
        &self,
        address: u32,
        size: usize,
        progress: &dyn Fn(usize),
    ) -> Result<Vec<u8>, FlashError> {
        let mut measurement = self.measure("read", address, size);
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
                progress(done);
            }
        }
        measurement.completed = true;
        Ok(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    struct MemoryTarget {
        base: u32,
        selected: Cell<u32>,
        addresses: RefCell<Vec<u32>>,
        blocks: RefCell<Vec<u16>>,
        memory: RefCell<Vec<u8>>,
        cancelled: Cell<bool>,
    }

    impl WriteTarget for MemoryTarget {
        fn check(&self) -> Result<(), FlashError> {
            if self.cancelled.get() {
                Err(FlashError::Cancelled)
            } else {
                Ok(())
            }
        }
        fn address(&self, address: u32) -> Result<(), FlashError> {
            self.addresses.borrow_mut().push(address);
            self.selected.set(address);
            Ok(())
        }
        fn block(&self, block: u16, data: &[u8]) -> Result<(), FlashError> {
            self.blocks.borrow_mut().push(block);
            // Model ROMs that calculate offsets from the current transfer's
            // length, including the short final block.
            let start =
                (self.selected.get() - self.base) as usize + usize::from(block - 2) * data.len();
            self.memory.borrow_mut()[start..start + data.len()].copy_from_slice(data);
            Ok(())
        }
    }

    fn memory_target(size: usize) -> MemoryTarget {
        MemoryTarget {
            base: 0x08000000,
            selected: Cell::new(0x08000000),
            addresses: RefCell::new(Vec::new()),
            blocks: RefCell::new(Vec::new()),
            memory: RefCell::new(vec![0xff; size]),
            cancelled: Cell::new(false),
        }
    }

    #[test]
    fn erased_writes_preserve_holes_and_short_tail_addresses() {
        let data = [1, 2, 3, 4, 0xff, 0xff, 0xff, 0xff, 5, 6, 7, 8, 9];
        let target = memory_target(data.len());
        let skipped =
            program_erased(&target, 4, target.base, &data, true, &|_| {}).expect("erased write");
        assert_eq!(skipped, 4);
        assert_eq!(*target.memory.borrow(), data);
        assert_eq!(
            *target.addresses.borrow(),
            [target.base, target.base + 8, target.base + 12]
        );
        assert_eq!(*target.blocks.borrow(), [2, 2, 2]);
    }

    #[test]
    fn all_blank_writes_do_not_send_downloads_and_remain_cancellable() {
        let target = memory_target(16);
        let progress = RefCell::new(Vec::new());
        assert_eq!(
            program_erased(&target, 4, target.base, &[0xff; 16], true, &|done| progress
                .borrow_mut()
                .push(done))
            .expect("blank write"),
            16
        );
        assert!(target.addresses.borrow().is_empty());
        assert!(target.blocks.borrow().is_empty());
        assert_eq!(*progress.borrow(), [4, 8, 12, 16]);
        assert!(matches!(
            program_erased(&target, 4, target.base, &[0xff; 16], true, &|_| target
                .cancelled
                .set(true)),
            Err(FlashError::Cancelled)
        ));
    }

    #[test]
    fn erased_writes_restart_before_the_block_number_wraps() {
        let data = vec![0xa5; DATA_BLOCKS_PER_WINDOW + 1];
        let target = memory_target(data.len());
        assert_eq!(
            program_erased(&target, 1, target.base, &data, true, &|_| {}).expect("windowed write"),
            0
        );
        assert_eq!(*target.memory.borrow(), data);
        assert_eq!(
            *target.addresses.borrow(),
            [target.base, target.base + DATA_BLOCKS_PER_WINDOW as u32]
        );
        assert_eq!(*target.blocks.borrow().last().expect("last block"), 2);
    }

    #[test]
    fn zero_erased_cnvm_must_program_ff_padding_instead_of_skipping_it() {
        let data = [1, 2, 3, 4, 0xff, 0xff, 0xff, 0xff, 5, 6, 7, 8];
        let target = memory_target(data.len());
        target.memory.borrow_mut().fill(0);
        let skipped =
            program_erased(&target, 4, target.base, &data, false, &|_| {}).expect("CNVM write");
        assert_eq!(skipped, 0);
        assert_eq!(*target.memory.borrow(), data);
        assert_eq!(*target.blocks.borrow(), [2, 3, 4]);
        let chip = super::super::chips::lookup("GD32H77EIW").expect("supported model");
        assert!(!chip.region("CNVM").expect("CNVM").dfu_skip_erased_ff);
        assert!(chip.region("ECNVM").expect("ECNVM").dfu_skip_erased_ff);
    }

    fn scripted_wait(
        states: &[[u8; 6]],
        download: bool,
        recover: bool,
        early_poll: bool,
    ) -> (Vec<u8>, Vec<Duration>) {
        let mut states = states.iter();
        let mut requests = Vec::new();
        let mut sleeps = Vec::new();
        wait_for_state(
            download,
            recover,
            early_poll,
            || {
                states
                    .next()
                    .copied()
                    .ok_or_else(|| error("status script exhausted"))
            },
            |request| {
                requests.push(request);
                Ok(())
            },
            |delay| {
                sleeps.push(delay);
                Ok(())
            },
        )
        .expect("script reaches the requested idle state");
        assert!(
            states.next().is_none(),
            "all state transitions were checked"
        );
        (requests, sleeps)
    }

    #[test]
    fn abort_and_clear_recheck_status_without_using_stale_poll_delay() {
        for state in [5, 9, 10] {
            let (requests, sleeps) = scripted_wait(
                &[[0, 100, 0, 0, state, 0], [0, 0, 0, 0, 2, 0]],
                false,
                true,
                true,
            );
            assert_eq!(requests, if state == 10 { vec![4] } else { vec![6] });
            assert!(
                sleeps.is_empty(),
                "idle/error recovery must not wait on an old status"
            );
        }
    }

    #[test]
    fn zero_busy_poll_timeout_does_not_add_a_host_sleep() {
        let (requests, sleeps) =
            scripted_wait(&[[0, 0, 0, 0, 4, 0], [0, 0, 0, 0, 5, 0]], true, false, true);
        assert!(requests.is_empty());
        assert!(sleeps.is_empty());
    }

    #[test]
    fn busy_poll_timeout_is_honored_before_the_next_status() {
        let (requests, sleeps) =
            scripted_wait(&[[0, 7, 0, 0, 4, 0], [0, 0, 0, 0, 5, 0]], true, false, true);
        assert!(requests.is_empty());
        assert_eq!(sleeps, [Duration::from_millis(7)]);
    }

    #[test]
    fn early_poll_is_limited_to_the_first_known_download_busy_response() {
        let ready = [0, 0, 0, 0, 5, 0];
        for ms in [60, 80] {
            let busy = [0, ms, 0, 0, 4, 0];
            let delay = Duration::from_millis(ms.into());
            assert_eq!(
                scripted_wait(&[busy, ready], true, false, true),
                (vec![], vec![])
            );
            assert_eq!(
                scripted_wait(&[busy, busy, ready], true, false, true).1,
                [delay]
            );
            assert_eq!(scripted_wait(&[busy, ready], true, false, false).1, [delay]);
            assert_eq!(
                scripted_wait(&[busy, [0, 0, 0, 0, 2, 0]], false, true, true).1,
                [delay]
            );
            assert_eq!(
                scripted_wait(&[[0, ms, 0, 0, 3, 0], ready], true, false, true).1,
                [delay]
            );
        }
    }

    #[test]
    fn polling_propagates_cancellation_and_usb_errors_without_retrying() {
        let requests = std::cell::Cell::new(0);
        let sleeps = std::cell::Cell::new(0);
        let unexpected_request = |_| {
            requests.set(requests.get() + 1);
            Err(error("unexpected recovery request"))
        };
        let unexpected_sleep = |_| {
            sleeps.set(sleeps.get() + 1);
            Err(error("unexpected sleep"))
        };
        let result = wait_for_state(
            true,
            false,
            true,
            || Err(FlashError::Cancelled),
            unexpected_request,
            unexpected_sleep,
        );
        assert!(matches!(result, Err(FlashError::Cancelled)));

        let result = wait_for_state(
            false,
            false,
            true,
            || Ok([0, 100, 0, 0, 5, 0]),
            |_| Err(error("USB abort failed")),
            unexpected_sleep,
        );
        assert!(result.is_err());

        for status in [[1, 100, 0, 0, 10, 0], [0, 0, 0, 0, 8, 0]] {
            let result = wait_for_state(
                true,
                false,
                true,
                || Ok(status),
                unexpected_request,
                unexpected_sleep,
            );
            assert!(result.is_err());
        }
        assert_eq!(requests.get(), 0);
        assert_eq!(sleeps.get(), 0);
    }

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
