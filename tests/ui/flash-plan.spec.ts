import { test, expect } from "playwright/test";
import { openUi } from "./helpers/serial-log";

test("flash map checks selected files, overlaps, capacity and protected data", async ({
  page,
}) => {
  test.setTimeout(30000);
  await page.setViewportSize({ width: 1380, height: 880 });
  await openUi(page, "/flash", "zh-CN", ["COM7", "COM8"]);
  const map = page.locator(".flash-map");
  const start = page.locator('.segment-layout:visible input[id$="-start"]');
  const end = page.locator('.segment-layout:visible input[id$="-end"]');
  const submit = page.getByRole("button", { name: "开始烧录", exact: true });
  async function image(index: number, name: string, kib: number, addr: string) {
    if (index) await page.getByRole("button", { name: /添加烧录分段/ }).click();
    await start.nth(index).fill(addr);
    const chooser = page.waitForEvent("filechooser");
    await page
      .locator(".segment-layout:visible .ops-browse-btn")
      .nth(index)
      .click();
    await (
      await chooser
    ).setFiles({
      name,
      mimeType: "application/octet-stream",
      buffer: Buffer.alloc(kib * 1024, 0x5a),
    });
    await expect(map.locator(".region")).toHaveCount(index + 1);
  }
  async function shot(name: string) {
    if (!process.env.FLASH_SCREENSHOTS) return;
    await page.mouse.move(10, 10);
    await page.locator("#flash-segments-title").click();
    await page.screenshot({
      path: process.env.FLASH_SCREENSHOTS + "/" + name + ".png",
      animations: "disabled",
    });
  }
  await image(0, "bootloader.bin", 256, "0x00000000");
  await expect(map).toContainText("检查通过");
  await image(1, "application.bin", 3072, "0x00040000");
  await image(2, "resources.bin", 2048, "0x00400000");
  await expect(submit).toBeEnabled();
  await expect(map).toContainText("65.6%");
  await shot("flash-plan");
  await map.locator(".region").nth(2).click();
  await expect(start.nth(2)).toBeFocused();
  await start.nth(2).fill("0x002C0000");
  await end.nth(2).fill("0x004C0000");
  await expect(map).toContainText("重叠 512 KiB");
  await expect(submit).toBeDisabled();
  await shot("flash-conflict");
  const toggle = map.locator(".map-toggle");
  for (const width of [1380, 1024]) {
    await page.setViewportSize({ width, height: width === 1024 ? 680 : 880 });
    await toggle.scrollIntoViewIfNeeded();
    await expect(toggle).toHaveText("Flash 地址分布");
    expect(
      await toggle.evaluate(
        (el) =>
          el.scrollWidth <= el.clientWidth &&
          el.getBoundingClientRect().right <=
            el.nextElementSibling!.getBoundingClientRect().left &&
          getComputedStyle(el, "::before").content === "none",
      ),
    ).toBe(true);
    await toggle.click();
    await expect(map.locator(".region").first()).toBeHidden();
    await toggle.click();
    if (width === 1024 && process.env.FLASH_SCREENSHOTS)
      await map.screenshot({
        path: process.env.FLASH_SCREENSHOTS + "/flash-compact.png",
        animations: "disabled",
      });
  }
  await page.setViewportSize({ width: 1380, height: 880 });
  await start.nth(2).fill("0x00640000");
  await end.nth(2).fill("0x00840000");
  await expect(map).toContainText("超出 Flash");
  await expect(submit).toBeDisabled();
  await shot("flash-limit");
  await start.nth(2).fill("0x00600000");
  await end.nth(2).fill("0x00800000");
  await expect(map).toContainText("可能覆盖");
  await expect(submit).toBeEnabled();
  await submit.click();
  await expect(page.getByText("烧录前请确认风险")).toBeVisible();
  await page.getByRole("button", { name: "取消", exact: true }).click();
  await map.locator("summary").click();
  await expect(map.locator("code").first()).toContainText(/[a-f0-9]{64}/);
});
