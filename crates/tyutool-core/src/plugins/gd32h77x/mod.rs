//! GD32H77X QIO packages over the ROM DfuSe interface.
mod chips;
mod layout;
pub(crate) mod package;
mod protocol;
pub mod swd;

use crate::{
    error::FlashError,
    flash_event::{FlashEvent, FlashMilestone, FlashPhase, FlashTransferOperation},
    job::{FlashJob, FlashMode},
    plugin::FlashPlugin,
};
use std::sync::atomic::{AtomicBool, Ordering};

pub struct Gd32h77xPlugin;

#[derive(Default)]
struct SectorPlan {
    erase: Vec<std::ops::Range<usize>>,
    write: Vec<std::ops::Range<usize>>,
}

fn append_sector(runs: &mut Vec<std::ops::Range<usize>>, start: usize, size: usize) {
    if let Some(last) = runs.last_mut().filter(|run| run.end == start) {
        last.end += size;
    } else {
        runs.push(start..start + size);
    }
}

// Only for regions with a confirmed 0xff erased state. Compare the padded
// bytes too, and rewrite the entire changed sector after erasing it.
fn plan_ff_sectors(
    current: &[u8],
    desired: &[u8],
    sector: usize,
) -> Result<SectorPlan, FlashError> {
    if current.len() != desired.len() || sector == 0 || !desired.len().is_multiple_of(sector) {
        return Err(error("invalid DFU sector comparison range"));
    }
    let mut plan = SectorPlan::default();
    for (index, (old, new)) in current
        .chunks_exact(sector)
        .zip(desired.chunks_exact(sector))
        .enumerate()
    {
        if old == new {
            continue;
        }
        if old.iter().any(|&byte| byte != 0xff) {
            append_sector(&mut plan.erase, index * sector, sector);
        }
        if new.iter().any(|&byte| byte != 0xff) {
            append_sector(&mut plan.write, index * sector, sector);
        }
    }
    Ok(plan)
}

fn transfer_runs(
    operation: FlashTransferOperation,
    base: u32,
    runs: &[std::ops::Range<usize>],
    progress: &dyn Fn(FlashEvent),
    mut transfer: impl FnMut(u32, std::ops::Range<usize>, &dyn Fn(usize)) -> Result<(), FlashError>,
) -> Result<(), FlashError> {
    let Some(first) = runs.first() else {
        return Ok(());
    };
    let total: usize = runs.iter().map(|run| run.len()).sum();
    begin_transfer(operation, base + first.start as u32, total, progress);
    let mut completed = 0;
    for run in runs {
        transfer(base + run.start as u32, run.clone(), &|done| {
            progress(FlashEvent::Percent {
                value: ((completed + done) * 100 / total) as u8,
            });
        })?;
        completed += run.len();
    }
    Ok(())
}

pub(super) fn error(message: impl std::fmt::Display) -> FlashError {
    FlashError::Plugin(format!("GD32H77X: {message}"))
}

fn begin_transfer(
    operation: FlashTransferOperation,
    address: u32,
    bytes: usize,
    progress: &dyn Fn(FlashEvent),
) {
    progress(FlashEvent::Phase {
        phase: FlashPhase::Transfer {
            operation,
            address,
            bytes: bytes as u32,
        },
    });
    progress(FlashEvent::Percent { value: 0 });
}

impl FlashPlugin for Gd32h77xPlugin {
    fn id(&self) -> &'static str {
        "GD32H77X"
    }

    fn run(
        &self,
        job: &FlashJob,
        cancel: &AtomicBool,
        progress: &dyn Fn(FlashEvent),
    ) -> Result<(), FlashError> {
        if cancel.load(Ordering::Relaxed) {
            return Err(FlashError::Cancelled);
        }
        if job.mode != FlashMode::Flash {
            return Err(error("select complete QIO package flashing for GD32H77X"));
        }
        let path: &str = match job.segments.as_deref() {
            Some([segment]) => &segment.firmware_path,
            None | Some([]) => job
                .firmware_path
                .as_deref()
                .ok_or_else(|| error("select a QIO package"))?,
            _ => return Err(error("select exactly one complete QIO package")),
        };
        // All package validation precedes opening the USB device.
        let plan = package::load(std::path::Path::new(path))?;
        if let Some(options) = &job.swd {
            return swd::flash(plan, options, &job.port, cancel, progress);
        }
        progress(FlashEvent::Phase {
            phase: FlashPhase::Connect,
        });
        let dfu = protocol::Dfu::open(&job.port, plan.target, cancel)?;
        dfu.settle()?;
        progress(FlashEvent::Milestone {
            milestone: FlashMilestone::Connected {
                chip_info: Some(format!(
                    "GD32H77X ROM USB DFU (package target {})",
                    plan.target
                )),
            },
        });
        if let Some(repair) = plan.repair {
            begin_transfer(
                FlashTransferOperation::Erase,
                repair.address,
                repair.size as usize,
                progress,
            );
            dfu.erase_range(
                repair.address,
                repair.size as usize,
                repair.erase as usize,
                &|done| {
                    progress(FlashEvent::Percent {
                        value: (done * 100 / repair.size as usize) as u8,
                    });
                },
            )?;
            begin_transfer(
                FlashTransferOperation::Verify,
                repair.address,
                repair.size as usize,
                progress,
            );
            if dfu
                .read(repair.address, repair.size as usize, &|done| {
                    progress(FlashEvent::Percent {
                        value: (done * 100 / repair.size as usize).min(99) as u8,
                    });
                })?
                .iter()
                .any(|b| *b != 0xff)
            {
                return Err(error("repair source erase verification failed"));
            }
            progress(FlashEvent::Percent { value: 100 });
        }
        let full = std::env::var("TYUTOOL_GD32_DFU_FULL").as_deref() == Ok("1");
        for image in &plan.images {
            let skip_erased_ff = chips::lookup(plan.target)?.regions.iter().any(|region| {
                region.contains(image.address, image.data.len() as u32) && region.dfu_skip_erased_ff
            });
            let sectors = if skip_erased_ff && !full {
                progress(FlashEvent::Phase {
                    phase: FlashPhase::Read,
                });
                let current = dfu.read(image.address, image.data.len(), &|done| {
                    progress(FlashEvent::Percent {
                        value: (done * 100 / image.data.len()) as u8,
                    });
                })?;
                plan_ff_sectors(&current, &image.data, image.erase)?
            } else {
                let full = Vec::from_iter(std::iter::once(0..image.data.len()));
                SectorPlan {
                    erase: full.clone(),
                    write: full,
                }
            };
            log::info!(
                "[gd32h77x DFU] address=0x{:08X} sectors={} erase={} write={}",
                image.address,
                image.data.len() / image.erase,
                sectors.erase.iter().map(|r| r.len()).sum::<usize>() / image.erase,
                sectors.write.iter().map(|r| r.len()).sum::<usize>() / image.erase
            );
            transfer_runs(
                FlashTransferOperation::Erase,
                image.address,
                &sectors.erase,
                progress,
                |address, run, report| dfu.erase_range(address, run.len(), image.erase, report),
            )?;
            transfer_runs(
                FlashTransferOperation::Write,
                image.address,
                &sectors.write,
                progress,
                |address, run, report| {
                    dfu.write_erased(address, &image.data[run], skip_erased_ff, report)
                },
            )?;
            begin_transfer(
                FlashTransferOperation::Verify,
                image.address,
                image.data.len(),
                progress,
            );
            if dfu.read(image.address, image.data.len(), &|done| {
                progress(FlashEvent::Percent {
                    value: (done * 100 / image.data.len()).min(99) as u8,
                });
            })? != image.data
            {
                return Err(error(format!(
                    "readback mismatch at 0x{:08X}",
                    image.address
                )));
            }
            progress(FlashEvent::Percent { value: 100 });
        }
        progress(FlashEvent::Milestone {
            milestone: FlashMilestone::VerifyPassed,
        });
        progress(FlashEvent::Warning { message: "GD32H77X: verification passed. Release BOOT and reset or power-cycle the board to start the application.".into() });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ecnvm_mixed_sectors_preserve_matches_and_clear_stale_padding() {
        let old = [1, 2, 0xff, 0xff, 3, 4, 5, 6, 7, 8, 9, 10];
        let new = [1, 2, 3, 4, 3, 0xff, 0xff, 0xff, 7, 8, 9, 11];
        let plan = plan_ff_sectors(&old, &new, 2).expect("sector plan");
        assert_eq!(plan.erase, [4..8, 10..12]);
        assert_eq!(plan.write, [2..6, 10..12]);
        let mut memory = old;
        for run in plan.erase {
            memory[run].fill(0xff);
        }
        let mut addresses = Vec::new();
        let percentages = std::cell::RefCell::new(Vec::new());
        transfer_runs(
            FlashTransferOperation::Write,
            0x08200000,
            &plan.write,
            &|event| {
                if let FlashEvent::Percent { value } = event {
                    percentages.borrow_mut().push(value);
                }
            },
            |address, run, report| {
                addresses.push(address);
                for i in run.clone() {
                    assert_eq!(memory[i], 0xff);
                    memory[i] = new[i];
                }
                report(run.len());
                Ok(())
            },
        )
        .expect("program");
        assert_eq!(memory, new);
        assert_eq!(addresses, [0x08200002, 0x0820000a]);
        assert_eq!(*percentages.borrow(), [0, 66, 100]);
    }

    #[test]
    fn ecnvm_full_size_repeat_blank_and_changed_images() {
        let size = 1_810_432;
        let data = vec![0x35; size];
        let repeat = plan_ff_sectors(&data, &data, 4096).expect("repeat");
        assert!(repeat.erase.is_empty() && repeat.write.is_empty());
        let blank = plan_ff_sectors(&vec![0xff; size], &data, 4096).expect("blank");
        assert!(blank.erase.is_empty());
        assert_eq!(blank.write.len(), 1);
        assert_eq!(blank.write[0], 0..size);
        let changed = plan_ff_sectors(&vec![0; size], &data, 4096).expect("changed");
        assert_eq!(changed.erase, blank.write);
        assert_eq!(changed.write, blank.write);
        assert!(plan_ff_sectors(&data[..size - 1], &data, 4096).is_err());
        assert!(plan_ff_sectors(&data, &data, 0).is_err());
        assert!(plan_ff_sectors(&data, &data, 4095).is_err());
    }

    #[test]
    fn read_and_cancelled_flash_stop_before_opening_usb() {
        let plugin = Gd32h77xPlugin;
        let job = FlashJob::new(FlashMode::Read, "GD32H77X", "auto", 115200);
        assert!(plugin.run(&job, &AtomicBool::new(false), &|_| {}).is_err());
        let job = FlashJob::new(FlashMode::Flash, "GD32H77X", "auto", 115200);
        assert!(matches!(
            plugin.run(&job, &AtomicBool::new(true), &|_| {}),
            Err(FlashError::Cancelled)
        ));
    }
}
