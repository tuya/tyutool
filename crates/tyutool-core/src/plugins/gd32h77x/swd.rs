//! GD32H77X SWD adapter for the platform-validated pyOCD and vendor DFP.
use super::{error, layout::require, package::Plan, protocol::lock_device};
use crate::flash_event::FlashTransferOperation;
use crate::{FlashError, FlashEvent, FlashMilestone, FlashPhase, SwdOptions};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::Read,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};

const PACK_SHA256: &str = "94ed659f9adb58c881114858e9a13dba4a0540765c4d9e4d305a24e13ca5dee6";
const SWD_ERASE: usize = 0x10000;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SwdProbe {
    pub id: String,
    pub label: String,
}

struct Runner<'a> {
    python: String,
    dir: tempfile::TempDir,
    cancel: &'a AtomicBool,
}

trait SwdCommands {
    fn directory(&self) -> &Path;
    fn command(&self, subcommand: &str, args: &[String]) -> Result<String, FlashError>;
    fn command_progress(
        &self,
        subcommand: &str,
        args: &[String],
        _progress: &dyn Fn(ProgressUpdate),
    ) -> Result<String, FlashError> {
        self.command(subcommand, args)
    }
}

#[derive(Debug, Deserialize)]
struct ProgressUpdate {
    operation: FlashTransferOperation,
    percent: u8,
}

#[derive(Default)]
struct ProgressDecoder {
    pending: String,
}

impl ProgressDecoder {
    fn push(&mut self, text: &str, progress: &dyn Fn(ProgressUpdate)) -> Result<(), FlashError> {
        self.pending.push_str(text);
        while let Some(end) = self.pending.find('\n') {
            let line: String = self.pending.drain(..=end).collect();
            let update: ProgressUpdate = serde_json::from_str(line.trim()).map_err(error)?;
            require(update.percent <= 100, "invalid pyOCD progress percentage")?;
            progress(update);
        }
        require(
            self.pending.len() <= 4096,
            "oversized pyOCD progress record",
        )
    }
}

impl SwdCommands for Runner<'_> {
    fn directory(&self) -> &Path {
        self.dir.path()
    }
    fn command(&self, subcommand: &str, args: &[String]) -> Result<String, FlashError> {
        self.pyocd(subcommand, args)
    }
    fn command_progress(
        &self,
        subcommand: &str,
        args: &[String],
        progress: &dyn Fn(ProgressUpdate),
    ) -> Result<String, FlashError> {
        self.pyocd_progress(subcommand, args, progress)
    }
}

struct RunningChild(std::process::Child);

impl Drop for RunningChild {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl<'a> Runner<'a> {
    fn new(python: &str, cancel: &'a AtomicBool) -> Result<Self, FlashError> {
        let python = if python.trim().is_empty() {
            std::env::var("TYUTOOL_SWD_PYTHON").unwrap_or_else(|_| "python".into())
        } else {
            python.to_owned()
        };
        let python = if Path::new(&python).components().count() > 1 {
            fs::canonicalize(&python)?.to_string_lossy().into_owned()
        } else {
            python
        };
        let root = crate::paths::temp_dir(crate::paths::SHARED_ID);
        fs::create_dir_all(&root)?;
        let dir = tempfile::Builder::new()
            .prefix("gd32h77x-swd-")
            .tempdir_in(root)?;
        fs::create_dir(dir.path().join("user"))?;
        let runner = Self {
            python,
            dir,
            cancel,
        };
        let version = runner.run(
            &[
                "-c".into(),
                "import importlib.metadata; print(importlib.metadata.version('pyocd'))".into(),
            ],
            Duration::from_secs(30),
        )?;
        require(
            version.trim() == "0.46.0",
            "SWD requires pyocd==0.46.0 in the selected Python environment",
        )?;
        Ok(runner)
    }

    fn run(&self, args: &[String], timeout: Duration) -> Result<String, FlashError> {
        self.run_progress(args, timeout, &|_| {})
    }

    fn run_progress(
        &self,
        args: &[String],
        timeout: Duration,
        progress: &dyn Fn(ProgressUpdate),
    ) -> Result<String, FlashError> {
        if self.cancel.load(Ordering::Relaxed) {
            return Err(FlashError::Cancelled);
        }
        let output_path = self.dir.path().join("stdout.log");
        let error_path = self.dir.path().join("stderr.log");
        let progress_path = self.dir.path().join("progress.jsonl");
        File::create(&progress_path)?;
        let mut progress_file = File::open(&progress_path)?;
        let mut decoder = ProgressDecoder::default();
        let mut command = Command::new(&self.python);
        command
            .args(args)
            .current_dir(self.dir.path())
            .env("PYOCD_USER_DIR", self.dir.path().join("user"))
            .env("PYTHONIOENCODING", "utf-8")
            .env("TYUTOOL_SWD_PROGRESS_FILE", &progress_path)
            .stdin(Stdio::null())
            .stdout(File::create(&output_path)?)
            .stderr(File::create(&error_path)?);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x08000000); // CREATE_NO_WINDOW
        }
        let mut child = RunningChild(
            command
                .spawn()
                .map_err(|e| error(format!("cannot launch SWD Python {}: {e}", self.python)))?,
        );
        let started = Instant::now();
        let status = loop {
            if self.cancel.load(Ordering::Relaxed) || started.elapsed() > timeout {
                return if self.cancel.load(Ordering::Relaxed) {
                    Err(FlashError::Cancelled)
                } else {
                    Err(error("pyOCD operation timed out; target may remain halted"))
                };
            }
            let mut updates = String::new();
            progress_file.read_to_string(&mut updates)?;
            decoder.push(&updates, progress)?;
            if let Some(status) = child.0.try_wait()? {
                let mut final_updates = String::new();
                progress_file.read_to_string(&mut final_updates)?;
                decoder.push(&final_updates, progress)?;
                break status;
            }
            thread::sleep(Duration::from_millis(50));
        };
        let read = |path: &Path| -> Result<String, FlashError> {
            let mut text = String::new();
            File::open(path)?
                .take(8 * 1024 * 1024)
                .read_to_string(&mut text)?;
            Ok(text)
        };
        let output = read(&output_path)?;
        let diagnostics = read(&error_path)?;
        log::debug!("[gd32h77x SWD] {diagnostics}");
        if !status.success() {
            let message: String = format!("{output}\n{diagnostics}")
                .chars()
                .take(4000)
                .collect();
            return Err(error(format!("pyOCD failed: {message}")));
        }
        Ok(output)
    }

    fn pyocd(&self, subcommand: &str, args: &[String]) -> Result<String, FlashError> {
        self.pyocd_progress(subcommand, args, &|_| {})
    }

    fn pyocd_progress(
        &self,
        subcommand: &str,
        args: &[String],
        progress: &dyn Fn(ProgressUpdate),
    ) -> Result<String, FlashError> {
        let mut command = vec![
            "-u".into(),
            "-c".into(),
            include_str!("pyocd_progress.py").into(),
            subcommand.into(),
            "--no-config".into(),
            "--project".into(),
            self.dir.path().to_string_lossy().into_owned(),
            "--script".into(),
            if cfg!(windows) { "NUL" } else { "/dev/null" }.into(),
        ];
        command.extend_from_slice(args);
        self.run_progress(
            &command,
            Duration::from_secs(if subcommand == "json" { 30 } else { 300 }),
            progress,
        )
    }

    fn probes(&self) -> Result<Vec<SwdProbe>, FlashError> {
        parse_probes(&self.pyocd("json", &["--probes".into()])?)
    }
}

fn parse_probes(output: &str) -> Result<Vec<SwdProbe>, FlashError> {
    let document: Value = serde_json::from_str(output).map_err(error)?;
    require(document["status"] == 0, "pyOCD probe discovery failed")?;
    document["boards"]
        .as_array()
        .ok_or_else(|| error("missing pyOCD probe list"))?
        .iter()
        .map(|entry| {
            let id = entry["unique_id"]
                .as_str()
                .filter(|id| !id.is_empty())
                .ok_or_else(|| error("probe has no stable ID"))?
                .to_owned();
            let info = entry["info"].as_str().unwrap_or("SWD");
            Ok(SwdProbe {
                label: format!("{info} ({id})"),
                id,
            })
        })
        .collect()
}

pub fn list_swd_probes(python: &str) -> Result<Vec<SwdProbe>, FlashError> {
    Runner::new(python, &AtomicBool::new(false))?.probes()
}

fn select_probe(probes: &[SwdProbe], selector: &str) -> Result<String, FlashError> {
    let matches: Vec<_> = probes
        .iter()
        .filter(|probe| selector.is_empty() || selector == "auto" || probe.id == selector)
        .collect();
    require(
        matches.len() == 1,
        "select exactly one connected SWD probe by its full ID",
    )?;
    Ok(matches[0].id.clone())
}

pub(super) fn prepare(plan: &mut Plan) -> Result<(), FlashError> {
    for image in &mut plan.images {
        let length = image.data.len().div_ceil(SWD_ERASE) * SWD_ERASE;
        require(
            image.address.is_multiple_of(SWD_ERASE as u32) && length <= image.capacity as usize,
            "SWD 64 KiB sector padding exceeds or misaligns a payload partition",
        )?;
        if let Some(repair) = plan.repair {
            require(
                image.address >= repair.end() || image.address + length as u32 <= repair.address,
                "SWD sector padding overlaps hardware repair source",
            )?;
        }
        image.data.resize(length, 0xff);
        image.erase = SWD_ERASE;
    }
    if let Some(repair) = plan.repair {
        require(
            repair.address.is_multiple_of(SWD_ERASE as u32)
                && repair.size.is_multiple_of(SWD_ERASE as u32),
            "repair source is not aligned to SWD sectors",
        )?;
    }
    Ok(())
}

fn verified_pack(runner: &Runner<'_>, configured: &str) -> Result<PathBuf, FlashError> {
    let path = if configured.trim().is_empty() {
        std::env::var("GD32H77X_DFP_PACK").unwrap_or_default()
    } else {
        configured.to_owned()
    };
    require(
        !path.is_empty(),
        "select GigaDevice.GD32H77x_78x_DFP.0.6.1.pack or set GD32H77X_DFP_PACK",
    )?;
    let destination = runner.dir.path().join("approved.pack");
    require(
        fs::metadata(&path)?.len() <= 512 * 1024 * 1024,
        "DFP exceeds 512 MiB",
    )?;
    fs::copy(path, &destination)?;
    let mut hash = Sha256::new();
    let mut file = File::open(&destination)?;
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let length = file.read(&mut buffer)?;
        if length == 0 {
            break;
        }
        hash.update(&buffer[..length]);
    }
    require(
        format!("{:x}", hash.finalize()) == PACK_SHA256,
        "DFP digest differs from the platform-approved 0.6.1 pack",
    )?;
    Ok(destination)
}

pub(super) fn flash(
    mut plan: Plan,
    options: &SwdOptions,
    selector: &str,
    cancel: &AtomicBool,
    progress: &dyn Fn(FlashEvent),
) -> Result<(), FlashError> {
    prepare(&mut plan)?;
    require(
        (1_000..=50_000_000).contains(&options.frequency_hz),
        "SWD frequency must be between 1 kHz and 50 MHz",
    )?;
    let runner = Runner::new(&options.python, cancel)?;
    let pack = verified_pack(&runner, &options.pack)?;
    let pack = pack.to_string_lossy().into_owned();
    let targets: Value = serde_json::from_str(
        &runner.pyocd("json", &["--targets".into(), "--pack".into(), pack.clone()])?,
    )
    .map_err(error)?;
    require(
        targets["targets"].as_array().is_some_and(|targets| {
            targets
                .iter()
                .filter(|t| {
                    t["part_number"]
                        .as_str()
                        .is_some_and(|name| name.eq_ignore_ascii_case(plan.target))
                        && t["vendor"]
                            .as_str()
                            .is_some_and(|name| name.eq_ignore_ascii_case("GigaDevice"))
                        && t["source"] == "pack"
                })
                .count()
                == 1
        }),
        "approved DFP does not expose the package target",
    )?;
    let probe = select_probe(&runner.probes()?, selector)?;
    let lock_path = format!("swd-{:x}", Sha256::digest(probe.as_bytes()));
    let _lock = lock_device(
        &crate::paths::temp_dir(crate::paths::SHARED_ID).join("usb-locks"),
        &lock_path,
    )?;
    progress(FlashEvent::Phase {
        phase: FlashPhase::Connect,
    });
    let common = vec![
        "-M".into(),
        "attach".into(),
        "-f".into(),
        options.frequency_hz.to_string(),
        "-O".into(),
        "auto_unlock=false".into(),
        "-O".into(),
        "dap_swj_use_dormant=true".into(),
        "-O".into(),
        "resume_on_disconnect=false".into(),
        "--pack".into(),
        pack,
        "--target".into(),
        plan.target.to_ascii_lowercase(),
        "--probe".into(),
        probe.clone(),
        "--no-wait".into(),
    ];
    execute_plan(&plan, &runner, &common, &probe, progress)
}

fn command_transfer(
    runner: &impl SwdCommands,
    subcommand: &str,
    args: &[String],
    address: u32,
    bytes: u32,
    operation: FlashTransferOperation,
    progress: &dyn Fn(FlashEvent),
) -> Result<String, FlashError> {
    let active = std::cell::RefCell::new(operation);
    let previous = std::cell::Cell::new(0);
    runner.command_progress(subcommand, args, &|update| {
        if *active.borrow() != update.operation {
            if previous.get() == 100 {
                progress(FlashEvent::Percent { value: 100 });
            }
            progress(FlashEvent::Phase {
                phase: FlashPhase::Transfer {
                    operation: update.operation.clone(),
                    address,
                    bytes,
                },
            });
            *active.borrow_mut() = update.operation;
        }
        previous.set(update.percent);
        // Keep the terminal 100% for a successfully exited command and exact readback comparison.
        progress(FlashEvent::Percent {
            value: update.percent.min(99),
        });
    })
}

fn execute_plan(
    plan: &Plan,
    runner: &impl SwdCommands,
    common: &[String],
    probe: &str,
    progress: &dyn Fn(FlashEvent),
) -> Result<(), FlashError> {
    // Actually connect and halt before announcing a successful connection.
    let mut connect = common.to_vec();
    connect.extend(["--command".into(), "halt".into()]);
    runner.command("commander", &connect)?;
    progress(FlashEvent::Milestone {
        milestone: FlashMilestone::Connected {
            chip_info: Some(format!("SWD {} (package target {})", probe, plan.target)),
        },
    });
    let mut transfers: Vec<(u32, &[u8])> = Vec::new();
    let repair_data = plan.repair.map(|range| vec![0xff; range.size as usize]);
    if let (Some(repair), Some(data)) = (plan.repair, repair_data.as_ref()) {
        transfers.push((repair.address, data));
    }
    transfers.extend(
        plan.images
            .iter()
            .map(|image| (image.address, image.data.as_slice())),
    );
    for (address, data) in transfers {
        let started = Instant::now();
        let repair = plan.repair.is_some_and(|range| range.address == address);
        let filename = if repair { "repair.bin" } else { "payload.bin" };
        let operation = if repair || std::env::var("TYUTOOL_GD32_SWD_FULL").as_deref() == Ok("1") {
            FlashTransferOperation::Erase
        } else {
            FlashTransferOperation::Verify
        };
        progress(FlashEvent::Phase {
            phase: FlashPhase::Transfer {
                operation: operation.clone(),
                address,
                bytes: data.len() as u32,
            },
        });
        fs::write(runner.directory().join(filename), data)?;
        let readback = runner.directory().join("readback.bin");
        if readback.exists() {
            fs::remove_file(&readback)?;
        }
        let mut args = common.to_vec();
        args.extend([
            "-O".into(),
            "keep_unwritten=false".into(),
            "-O".into(),
            "smart_flash=false".into(),
            "-O".into(),
            "chip_erase=sector".into(),
            "--command".into(),
            "reset halt".into(),
            "--command".into(),
            format!("load {filename} 0x{address:08X}"),
        ]);
        command_transfer(
            runner,
            "commander",
            &args,
            address,
            data.len() as u32,
            operation,
            progress,
        )?;
        require(
            fs::read(readback)? == data,
            "SWD sector-padded readback verification failed",
        )?;
        log::info!(
            "SWD timing 0x{address:08X} verified in {:?}",
            started.elapsed()
        );
        progress(FlashEvent::Percent { value: 100 });
    }
    progress(FlashEvent::Milestone {
        milestone: FlashMilestone::VerifyPassed,
    });
    progress(FlashEvent::Phase {
        phase: FlashPhase::Reboot,
    });
    let mut reset = common.to_vec();
    reset.extend(["--command".into(), "reset sysresetreq".into()]);
    runner.command("commander", &reset).map_err(|e| {
        error(format!(
            "firmware verified, but SWD reset failed: {e}. Reset the board manually"
        ))
    })?;
    progress(FlashEvent::Milestone {
        milestone: FlashMilestone::Rebooted,
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::package::Image;
    use super::*;
    use std::cell::RefCell;

    #[test]
    fn progress_records_survive_partial_file_reads_and_reject_invalid_values() {
        let mut decoder = ProgressDecoder::default();
        let updates = RefCell::new(Vec::new());
        let report = |update: ProgressUpdate| {
            updates
                .borrow_mut()
                .push((update.operation, update.percent))
        };
        decoder
            .push("{\"operation\":\"write\",\"per", &report)
            .expect("partial record");
        assert!(updates.borrow().is_empty());
        decoder
            .push(
                "cent\":37}\n{\"operation\":\"verify\",\"percent\":100}\n",
                &report,
            )
            .expect("complete records");
        assert_eq!(
            *updates.borrow(),
            vec![
                (FlashTransferOperation::Write, 37),
                (FlashTransferOperation::Verify, 100)
            ]
        );
        assert!(decoder
            .push("{\"operation\":\"write\",\"percent\":101}\n", &report)
            .is_err());
    }

    #[test]
    #[ignore = "child fixture used by live progress test"]
    fn live_progress_child_fixture() {
        let path =
            PathBuf::from(std::env::var("TYUTOOL_SWD_PROGRESS_FILE").expect("progress path"));
        fs::write(&path, "{\"operation\":\"write\",\"percent\":37}\n").expect("progress record");
        let acknowledgement = path.with_extension("ack");
        let started = Instant::now();
        while !acknowledgement.exists() && started.elapsed() < Duration::from_secs(3) {
            thread::sleep(Duration::from_millis(10));
        }
        assert!(
            acknowledgement.exists(),
            "parent must receive progress before child exits"
        );
    }

    #[test]
    fn progress_is_delivered_while_child_is_still_running() {
        let cancel = AtomicBool::new(false);
        let runner = Runner {
            python: std::env::current_exe()
                .expect("test executable")
                .to_string_lossy()
                .into_owned(),
            dir: tempfile::tempdir().expect("test directory"),
            cancel: &cancel,
        };
        let observed = RefCell::new(Vec::new());
        runner
            .run_progress(
                &[
                    "--exact".into(),
                    "plugins::gd32h77x::swd::tests::live_progress_child_fixture".into(),
                    "--ignored".into(),
                ],
                Duration::from_secs(5),
                &|update| {
                    observed.borrow_mut().push(update.percent);
                    fs::write(runner.dir.path().join("progress.ack"), b"received")
                        .expect("progress acknowledgement");
                },
            )
            .expect("live child progress");
        assert_eq!(*observed.borrow(), vec![37]);
    }

    struct FakeCommands {
        dir: tempfile::TempDir,
        calls: RefCell<Vec<String>>,
        corrupt_readback: bool,
        cancel_write: bool,
        fail_reset: bool,
    }

    impl SwdCommands for FakeCommands {
        fn directory(&self) -> &Path {
            self.dir.path()
        }
        fn command(&self, subcommand: &str, args: &[String]) -> Result<String, FlashError> {
            let call = format!("{subcommand} {}", args.join(" "));
            self.calls.borrow_mut().push(call.clone());
            if call.contains("load payload.bin") && self.cancel_write {
                return Err(FlashError::Cancelled);
            }
            if call.contains("load payload.bin") {
                let mut data = fs::read(self.dir.path().join("payload.bin"))?;
                if self.corrupt_readback {
                    data[0] ^= 1;
                }
                fs::write(self.dir.path().join("readback.bin"), data)?;
            }
            if call.contains("reset sysresetreq") && self.fail_reset {
                return Err(error("reset failed"));
            }
            Ok(String::new())
        }
    }

    #[test]
    fn reset_runs_only_after_every_transfer_is_verified() {
        for (corrupt_readback, cancel_write, fail_reset) in [
            (false, false, false),
            (true, false, false),
            (false, true, false),
            (false, false, true),
        ] {
            let runner = FakeCommands {
                dir: tempfile::tempdir().expect("isolated test directory"),
                calls: RefCell::new(Vec::new()),
                corrupt_readback,
                cancel_write,
                fail_reset,
            };
            let plan = Plan {
                target: "GD32H77EIW",
                repair: None,
                images: vec![
                    Image {
                        address: 0x08200000,
                        erase: SWD_ERASE,
                        capacity: SWD_ERASE as u32,
                        data: vec![0x12; SWD_ERASE],
                    },
                    Image {
                        address: 0x08000000,
                        erase: SWD_ERASE,
                        capacity: SWD_ERASE as u32,
                        data: vec![0x34; SWD_ERASE],
                    },
                ],
            };
            let events = RefCell::new(Vec::new());
            let result = execute_plan(&plan, &runner, &[], "test-probe", &|event| {
                events.borrow_mut().push(event)
            });
            let calls = runner.calls.borrow();
            let reset = calls
                .iter()
                .position(|call| call.contains("reset sysresetreq"));
            if corrupt_readback || cancel_write {
                assert!(result.is_err());
                assert!(reset.is_none());
                assert_eq!(
                    calls
                        .iter()
                        .filter(|call| call.contains("load payload.bin"))
                        .count(),
                    1
                );
            } else {
                assert_eq!(reset, Some(calls.len() - 1));
                assert_eq!(
                    calls
                        .iter()
                        .filter(|call| call.contains("load payload.bin"))
                        .count(),
                    2
                );
                assert_eq!(result.is_ok(), !fail_reset);
                if fail_reset {
                    assert!(result
                        .expect_err("reset failure")
                        .to_string()
                        .contains("firmware verified"));
                }
                assert_eq!(
                    events.borrow().iter().any(|event| matches!(
                        event,
                        FlashEvent::Milestone {
                            milestone: FlashMilestone::Rebooted
                        }
                    )),
                    !fail_reset
                );
            }
        }
    }

    #[test]
    fn rejects_unapproved_pack_before_any_probe_connection() {
        let dir = tempfile::tempdir().expect("test directory");
        let source = dir.path().join("unapproved.pack");
        fs::write(&source, b"unapproved vendor algorithm").expect("test pack");
        let cancel = AtomicBool::new(false);
        let runner = Runner {
            python: String::new(),
            dir: tempfile::tempdir().expect("isolated directory"),
            cancel: &cancel,
        };
        assert!(verified_pack(&runner, source.to_str().expect("test path")).is_err());
    }

    #[test]
    #[ignore = "child fixture used by subprocess timeout test"]
    fn sleeping_child_fixture() {
        thread::sleep(Duration::from_secs(30));
    }

    #[test]
    fn timed_out_child_is_stopped_and_reaped() {
        let cancel = AtomicBool::new(false);
        let runner = Runner {
            python: std::env::current_exe()
                .expect("test executable")
                .to_string_lossy()
                .into_owned(),
            dir: tempfile::tempdir().expect("isolated directory"),
            cancel: &cancel,
        };
        let result = runner.run(
            &[
                "--exact".into(),
                "plugins::gd32h77x::swd::tests::sleeping_child_fixture".into(),
                "--ignored".into(),
            ],
            Duration::from_millis(100),
        );
        assert!(result
            .expect_err("child timeout")
            .to_string()
            .contains("timed out"));
        let cancelled = thread::scope(|scope| {
            scope.spawn(|| {
                thread::sleep(Duration::from_millis(100));
                cancel.store(true, Ordering::Relaxed);
            });
            runner.run(
                &[
                    "--exact".into(),
                    "plugins::gd32h77x::swd::tests::sleeping_child_fixture".into(),
                    "--ignored".into(),
                ],
                Duration::from_secs(10),
            )
        });
        assert!(matches!(cancelled, Err(FlashError::Cancelled)));
    }

    #[test]
    fn swd_padding_cannot_erase_outside_payload_partition() {
        let mut plan = Plan {
            target: "GD32H77EIW",
            repair: None,
            images: vec![Image {
                address: 0x08200000,
                erase: 0x1000,
                data: vec![1; 0x1001],
                capacity: 0x20000,
            }],
        };
        prepare(&mut plan).expect("SWD padding");
        assert_eq!(plan.images[0].data.len(), SWD_ERASE);
        assert!(plan.images[0].data[0x1001..].iter().all(|b| *b == 0xff));
        plan.images[0].capacity = 0x2000;
        assert!(prepare(&mut plan).is_err());
        plan.images[0].capacity = 0x20000;
        plan.images[0].address += 0x1000;
        assert!(prepare(&mut plan).is_err());
    }

    #[test]
    fn discovery_requires_stable_ids_and_unambiguous_selection() {
        let probes = parse_probes(r#"{"status":0,"boards":[{"unique_id":"abc","info":"CMSIS-DAP"},{"unique_id":"def","info":"CMSIS-DAP"}]}"#).expect("probe list");
        assert!(select_probe(&probes, "auto").is_err());
        assert!(select_probe(&probes, "a").is_err());
        assert_eq!(select_probe(&probes, "abc").expect("exact ID"), "abc");
        assert!(parse_probes(r#"{"status":1,"boards":[]}"#).is_err());
    }
}
