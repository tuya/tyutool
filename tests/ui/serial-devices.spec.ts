import { test, expect } from "playwright/test";

test("remembers both project ports of a dual adapter across port changes and rejects a replacement", async ({
  page,
}) => {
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
  await page.routeWebSocket(
    new RegExp("^ws://127[.]0[.]0[.]1:9527/?$"),
    (socket) => {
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
    },
  );
  await page.goto("/serial-debug");
  await expect(page.locator("#sd-port")).toContainText("COM7");
  await page.locator("#sd-port").click();
  await page.getByRole("option", { name: /COM8/ }).click();
  await expect(page.locator("#sd-port")).toContainText("COM8");
  await page.locator('a[href="/flash"]').click();
  await expect(page.locator("#serial-port")).toContainText("COM7");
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
  await expect(page.locator("#serial-port")).toContainText("COM11");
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
