import { expect, test } from "playwright/test";

test("chip picker searches by module silkscreen, tracks recent chips, handles Detect fallback, and switches from firmware header", async ({
  page,
}) => {
  let probeReply: Record<string, unknown> = {
    status: "notFound",
    chipId: null,
    candidates: [],
    method: null,
    detail: null,
  };

  await page.addInitScript(() => {
    localStorage.setItem("tyutool-locale", "en");
    localStorage.setItem("tyutool-theme", "light");
    localStorage.removeItem("tyutool-recent-chips.v1");
  });

  await page.routeWebSocket(
    new RegExp("^ws://127[.]0[.]0[.]1:9527/?$"),
    (socket) => {
      socket.onMessage((raw) => {
        const req = JSON.parse(String(raw));
        if (req.type === "list_ports") {
          socket.send(
            JSON.stringify({
              type: "ports",
              ports: [
                {
                  path: "COM9",
                  name: "USB JTAG/serial debug unit",
                  usbVid: 0x303a,
                  usbPid: 0x1001,
                },
              ],
            }),
          );
        } else if (req.type === "probe_chip") {
          socket.send(
            JSON.stringify({
              type: "probe_chip_result",
              request_id: req.request_id,
              result: probeReply,
            }),
          );
        }
      });
    },
  );

  await page.goto("/flash");
  const trigger = page.locator("#chip-select");
  await expect(trigger).toContainText("T5AI");

  // Open picker: Espressif native USB VID 0x303A offers passive candidate pills
  await trigger.click();
  await expect(page.locator(".ty-chip-panel")).toBeVisible();
  await expect(page.locator(".ty-chip-context-banner")).toContainText(
    "Espressif native USB",
  );

  const searchInput = page.locator(".ty-chip-search-input");
  const rows = page.locator(".ty-chip-option");
  await expect(rows).toHaveCount(17);
  // Only the product name is shown next to the spec until a search matches.
  const main = rows.locator(".ty-chip-row-main");
  await expect(main).toHaveText(
    await rows.locator(".ty-chip-row-name").allTextContents(),
  );
  await expect(rows.getByText("9.5 MiB · DFU / SWD")).toBeVisible();
  await expect(
    page.getByRole("option", { name: "JieLi WL82 (USB)" }),
  ).toBeVisible();
  const t5 = page.getByRole("option", { name: "T5AI" });
  await searchInput.fill("T5-E1");
  await expect(t5.locator(".ty-chip-row-match")).toHaveText("T5-E1");
  await searchInput.fill("BK7258");
  await expect(rows).toHaveCount(0);
  await searchInput.fill("ESP32-P4-FUNCTION-EV");
  await expect(rows).toHaveCount(1);
  await expect(rows.locator(".ty-chip-row-match")).toHaveText(
    "ESP32-P4-FUNCTION-EV",
  );
  // Search by module silkscreen "CB3S" -> hits BK7231N and selects via Enter
  await searchInput.fill("CB3S");
  await expect(page.getByRole("option")).toHaveCount(1);
  await expect(
    page.getByRole("option", { name: "BK7231N", exact: true }),
  ).toBeVisible();
  await searchInput.press("Enter");
  await expect(trigger).toContainText("BK7231N");
  await expect(page.locator(".ty-chip-panel")).toBeHidden();

  // Re-open: Recent bar shows BK7231N as a button outside listbox; all 17 options stay unique
  await trigger.click();
  await expect(page.locator(".ty-chip-recent-bar button")).toHaveText([
    "BK7231N",
  ]);
  await expect(page.getByRole("option")).toHaveCount(17);

  // Opt-in Detect: NotFound shows fallback guidance while keeping search focused
  await page.locator(".ty-chip-detect-btn").click();
  await expect(page.locator(".ty-chip-context-banner")).toContainText(
    "hold BOOT",
  );
  await expect(searchInput).toBeFocused();

  // Opt-in Detect: Narrowed renders clickable candidate pills
  probeReply = {
    status: "narrowed",
    chipId: null,
    candidates: ["t3", "t5ai"],
    method: "beken-rom",
    detail: "Beken",
    flashHintMib: 4,
  };
  await page.locator(".ty-chip-detect-btn").click();
  await expect(page.locator(".ty-chip-context-banner")).toContainText(
    "4 MiB flash suggests T3",
  );
  await expect(trigger).toContainText("BK7231N");
  await page
    .locator(".ty-chip-context-banner .ty-chip-pill", { hasText: "T3" })
    .click();
  await expect(trigger).toContainText("T3");

  // Select a fake ESP32-S3 firmware binary (0xe9 header with chip_id = 9) -> 1-click switch in FlashAddressMap
  const esp32s3Image = Buffer.alloc(64, 0);
  esp32s3Image[0] = 0xe9;
  esp32s3Image[1] = 1;
  esp32s3Image[2] = 2;
  esp32s3Image[12] = 9;
  esp32s3Image[13] = 0;
  esp32s3Image[23] = 0;
  await page.locator('input[type="file"]').first().setInputFiles({
    name: "app.bin",
    mimeType: "application/octet-stream",
    buffer: esp32s3Image,
  });

  const switchBtn = page.locator(".flash-map .chip-switch-btn");
  await expect(switchBtn).toContainText("Switch to ESP32-S3");
  await switchBtn.click();
  await expect(trigger).toContainText("ESP32-S3");
  await expect(switchBtn).toBeHidden();
});
