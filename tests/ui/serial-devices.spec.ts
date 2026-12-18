import { test, expect } from "playwright/test";

test("labels a dual adapter, remembers both project ports and rejects a replacement", async ({
  page,
}, info) => {
  const usb = {
    name: "USB Dual Serial",
    usbVid: 0x1a86,
    usbPid: 0x55d2,
    usbSerial: "BOARD-01",
  };
  let rows = [
    { ...usb, path: "COM7", usbInterface: 0 },
    { ...usb, path: "COM8", usbInterface: 2 },
  ];
  let change = () => {};
  const writes: string[] = [];
  await page.addInitScript(() => {
    localStorage.setItem("tyutool-locale", "zh-CN");
    localStorage.setItem("tyutool-theme", "light");
  });
  await page.routeWebSocket(/^ws:\/\/127\.0\.0\.1:9527\/?$/, (socket) => {
    change = () =>
      socket.send(JSON.stringify({ type: "serial_ports_changed" }));
    socket.onMessage((raw) => {
      const req = JSON.parse(String(raw));
      if (req.type === "list_ports")
        socket.send(
          JSON.stringify({
            type: "ports",
            ports: [
              ...rows,
              { path: "COM3", name: "CH340", usbVid: 0x1a86, usbPid: 0x7523 },
            ],
          }),
        );
      if (
        [
          "serial_debug_open",
          "device_reset",
          "run_job",
          "serial_debug_send",
        ].includes(req.type)
      )
        writes.push(req.type);
    });
  });
  await page.goto("/toolbox");
  await page.locator('[data-tool-id="serial-devices"]').click();
  const entries = page.locator(".devices .entry");
  await expect(entries).toHaveCount(3);
  await expect(page.locator(".devices section")).toHaveCount(2);
  for (const [i, role] of ["flash_auth", "log"].entries()) {
    const entry = entries.nth(i);
    await entry.getByRole("button", { name: "标记", exact: true }).click();
    await entry.getByRole("textbox").fill("T5AI 一号板");
    await entry.getByRole("combobox").selectOption(role);
    await entry.getByRole("button", { name: "保存", exact: true }).click();
  }
  await page.screenshot({ path: info.outputPath("devices.png") });
  await entries.nth(1).getByRole("button", { name: "前往调试" }).click();
  await expect(page.locator("#sd-port")).toContainText("T5AI 一号板");
  await page.locator('a[href="/flash"]').click();
  await expect(page.locator("#serial-port")).toContainText("T5AI 一号板");
  await page.locator(".project-switch").click();
  const dialog = page.locator("dialog.projects");
  await dialog.getByRole("button", { name: /另存为项目/ }).click();
  await dialog.locator("#project-name").fill("Bench");
  await dialog.getByRole("button", { name: "保存并使用" }).click();
  await expect(dialog).toHaveCount(0);
  rows = [
    { ...usb, path: "COM11", usbInterface: 0 },
    { ...usb, path: "COM12", usbInterface: 2 },
  ];
  change();
  await expect(page.locator("#serial-port")).toContainText("COM11");
  await page.reload();
  await expect(page.locator("#serial-port")).toContainText("T5AI 一号板");
  await page.locator('a[href="/serial-debug"]').click();
  await expect(page.locator("#sd-port")).toContainText("COM12");
  await page.locator('a[href="/flash"]').click();
  rows = [{ ...usb, path: "COM11", usbInterface: 0, usbSerial: "OTHER" }];
  change();
  await expect(page.locator("#flash-port-feedback")).toContainText(
    "身份不唯一",
  );
  expect(writes).toEqual([]);
});
