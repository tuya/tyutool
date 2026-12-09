//! GD32H77EIW QIO v2 factory packages over the ROM DfuSe interface.
mod package;
mod protocol;

use crate::{
    error::FlashError,
    flash_event::{FlashEvent, FlashMilestone, FlashPhase},
    job::{FlashJob, FlashMode},
    plugin::FlashPlugin,
};
use std::sync::atomic::{AtomicBool, Ordering};

pub struct Gd32h77xPlugin;

pub(super) fn error(message: impl std::fmt::Display) -> FlashError {
    FlashError::Plugin(format!("GD32H77X: {message}"))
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
            return Err(error("select complete QIO package flashing for GD32H77EIW"));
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
        progress(FlashEvent::Phase {
            phase: FlashPhase::Connect,
        });
        let dfu = protocol::Dfu::open(&job.port, cancel)?;
        dfu.settle()?;
        progress(FlashEvent::Milestone {
            milestone: FlashMilestone::Connected {
                chip_info: Some("GD32H77X ROM USB DFU (GD32H77EIW profile)".into()),
            },
        });
        progress(FlashEvent::Phase {
            phase: FlashPhase::Erase,
        });
        dfu.erase_range(0x08700000, 0x20000, 0x1000, &|done| {
            progress(FlashEvent::Percent {
                value: (done * 100 / 0x20000) as u8,
            });
        })?;
        if dfu.read(0x08700000, 0x20000)?.iter().any(|b| *b != 0xff) {
            return Err(error("repair source erase verification failed"));
        }
        for (index, image) in plan.iter().enumerate() {
            progress(FlashEvent::Phase {
                phase: FlashPhase::Erase,
            });
            dfu.erase_range(image.address, image.data.len(), image.erase, &|done| {
                progress(FlashEvent::Percent {
                    value: (done * 100 / image.data.len()) as u8,
                });
            })?;
            progress(FlashEvent::Phase {
                phase: FlashPhase::WriteSegment {
                    current: index as u32 + 1,
                    total: plan.len() as u32,
                },
            });
            dfu.write(image.address, &image.data, &|done| {
                progress(FlashEvent::Percent {
                    value: (done * 100 / image.data.len()) as u8,
                })
            })?;
            progress(FlashEvent::Phase {
                phase: FlashPhase::Verify,
            });
            if dfu.read(image.address, image.data.len())? != image.data {
                return Err(error(format!(
                    "readback mismatch at 0x{:08X}",
                    image.address
                )));
            }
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
