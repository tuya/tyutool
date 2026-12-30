use std::time::Duration;

use serde::Serialize;

use super::{scsi, serial};

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts-rs", ts(export, export_to = "../../../src/bindings/"))]
#[serde(rename_all = "camelCase")]
pub enum JieliDeviceMode {
    Uart,
    UsbApplication,
    UsbBootloader,
    UsbRamLoader,
    Usb,
}

#[derive(Debug, Serialize)]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts-rs", ts(export, export_to = "../../../src/bindings/", optional_fields = nullable))]
#[serde(rename_all = "camelCase")]
pub struct JieliDeviceInfo {
    pub mode: JieliDeviceMode,
    // This can be a generic product label. Never use it to select a flash target.
    pub chip_model: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usb_node: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub flash_uuid: Option<String>,
}

/// Interactive clients query an already attached device. Only an explicit
/// "auto" selects USB, and a missing UART must never fall back to another device.
pub fn query_device_info(port: &str, baud: u32) -> Result<JieliDeviceInfo, &'static str> {
    match port.trim() {
        "auto" if !cfg!(any(target_os = "linux", target_os = "windows")) => Err("usbUnsupported"),
        "auto" => scsi::probe_usb(Duration::from_secs(2)).map_err(|_| "usbFailed"),
        "" => Err("portUnavailable"),
        _ if baud == 0 => Err("uartFailed"),
        name if !crate::serial::check_port_available(name).available => Err("portUnavailable"),
        name => serial::probe_serial(name, baud).map_err(|_| "uartFailed"),
    }
}

impl JieliDeviceInfo {
    // Keep the command-line format independent of the desktop translations.
    pub(super) fn cli_text(&self) -> String {
        let model = if self.mode == JieliDeviceMode::Uart && self.chip_model.is_empty() {
            "Unknown JieLi Device"
        } else {
            &self.chip_model
        };
        let mut out = format!("[*] Chip Model: {model}\n");
        match self.mode {
            JieliDeviceMode::UsbApplication | JieliDeviceMode::UsbBootloader => {
                let node = self.usb_node.as_deref().unwrap_or_default();
                out.push_str(&format!("[*] USB Device Node: {node}\n"));
                if self.mode == JieliDeviceMode::UsbBootloader {
                    out.push_str("[*] Status: Ready for flashing (In JieLi UBOOT Download Mode)\n");
                } else {
                    let hint = if model.contains("83") || model.contains("792") {
                        "wl83"
                    } else {
                        "wl82"
                    };
                    out.push_str(&format!(
                        "[*] Status: Ready for zero-boot USB flashing ('tyutool write -d {hint} -f <firmware.bin>')\n"
                    ));
                }
            }
            _ => {
                if let Some(uuid) = &self.flash_uuid {
                    out.push_str(&format!("[*] Flash UUID: {uuid}\n"));
                } else if self.mode == JieliDeviceMode::Uart {
                    out.push_str("[*] Flash UUID: N/A\n");
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_uart_target_does_not_select_usb() {
        assert_eq!(
            query_device_info("  ", 921600).unwrap_err(),
            "portUnavailable"
        );
        assert_eq!(query_device_info("COM9", 0).unwrap_err(), "uartFailed");
    }

    #[test]
    fn partial_info_keeps_cli_fallbacks_out_of_device_data() {
        let mut info = JieliDeviceInfo {
            mode: JieliDeviceMode::Uart,
            chip_model: String::new(),
            usb_node: None,
            flash_uuid: None,
        };
        assert_eq!(
            info.cli_text(),
            "[*] Chip Model: Unknown JieLi Device\n[*] Flash UUID: N/A\n"
        );
        assert_eq!(
            serde_json::to_value(&info).unwrap(),
            serde_json::json!({"mode":"uart","chipModel":""})
        );
        info.mode = JieliDeviceMode::UsbApplication;
        info.chip_model = "JL792 UDISK".into();
        info.usb_node = Some("E:".into());
        assert_eq!(info.cli_text(), "[*] Chip Model: JL792 UDISK\n[*] USB Device Node: E:\n[*] Status: Ready for zero-boot USB flashing ('tyutool write -d wl83 -f <firmware.bin>')\n");
        info.mode = JieliDeviceMode::UsbBootloader;
        assert!(info
            .cli_text()
            .ends_with("[*] Status: Ready for flashing (In JieLi UBOOT Download Mode)\n"));
        info.chip_model = "WL83".into();
        info.mode = JieliDeviceMode::UsbRamLoader;
        assert_eq!(info.cli_text(), "[*] Chip Model: WL83\n");
        info.flash_uuid = Some("00112233445566778899AABBCCDDEEFF".into());
        assert_eq!(
            info.cli_text(),
            "[*] Chip Model: WL83\n[*] Flash UUID: 00112233445566778899AABBCCDDEEFF\n"
        );
    }
}
