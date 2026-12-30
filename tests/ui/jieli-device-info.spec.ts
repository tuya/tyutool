import { expect, test } from "playwright/test";

for (const locale of ["en", "zh-CN"]) {
  test(`${locale}: JieLi device info is explicit, scoped and tied to the current target`, async ({
    page,
  }) => {
    await page.setViewportSize({ width: 1024, height: 680 });
    await page.addInitScript(
      (lang) => localStorage.setItem("tyutool-locale", lang),
      locale,
    );
    const requests: { port: string; baud: number }[] = [];
    const replies: ((result: object | string) => void)[] = [];
    await page.routeWebSocket(/^ws:\/\/127\.0\.0\.1:9527\/?$/, (socket) => {
      socket.onMessage((raw) => {
        const req = JSON.parse(String(raw));
        if (req.type === "list_ports") {
          socket.send(
            JSON.stringify({
              type: "ports",
              ports: [{ path: "COM9", name: "UART" }],
            }),
          );
        } else if (req.type === "jieli_device_info") {
          requests.push(req);
          replies.push((result) =>
            socket.send(
              JSON.stringify(
                typeof result === "string"
                  ? {
                      type: "error",
                      request_id: req.request_id,
                      message: result,
                    }
                  : {
                      type: "jieli_device_info_result",
                      request_id: req.request_id,
                      result,
                    },
              ),
            ),
          );
        }
      });
    });
    await page.goto("/flash");
    const chip = page.locator("#chip-select");
    const action = page.getByRole("button", {
      name: locale === "en" ? "Device info" : "设备信息",
    });
    await expect(chip).toContainText("T5AI");
    await expect(action).toHaveCount(0);
    const bar = page.locator(".conn-bar");
    const initialHeight = (await bar.boundingBox())!.height;
    await chip.click();
    await page.getByRole("option", { name: "JieLi WL82 (USB)" }).click();
    await expect(action).toBeVisible();
    await expect(page.locator(".ty-chip-panel")).toBeHidden();
    expect((await bar.boundingBox())!.height).toBeLessThanOrEqual(
      initialHeight + 1,
    );
    expect(requests).toHaveLength(0);
    await action.click();
    const dialog = page.getByRole("dialog");
    await expect(dialog).toBeVisible();
    await expect.poll(() => requests[0]?.port).toBe("auto");
    replies[0]({
      mode: "usbApplication",
      chipModel: "JL UDISK",
      usbNode: "E:",
    });
    await expect(dialog).toContainText("JL UDISK");
    await expect(dialog).toContainText("E:");
    await expect(dialog).not.toContainText("Flash UUID");
    await page.keyboard.press("Escape");
    await expect(action).toBeFocused();

    await chip.click();
    await page.getByRole("option", { name: "JieLi WL83 (USB)" }).click();
    await page.locator("#serial-port").click();
    await page.getByRole("option", { name: /COM9/ }).click();
    const baud = page.locator("input#baud-rate");
    await baud.fill("460800");
    await baud.press("Enter");
    await action.click();
    await expect
      .poll(() => requests[1])
      .toMatchObject({ port: "COM9", baud: 460800 });
    await expect(dialog).not.toContainText("JL UDISK");
    await page.keyboard.press("Escape");
    await expect(action).toBeDisabled();
    replies[1]({ mode: "uart", chipModel: "Old device" });
    await expect(action).toBeEnabled();
    await action.press("Enter");
    await expect.poll(() => requests.length).toBe(3);
    const uuid = "0123456789ABCDEF0123456789ABCDEF";
    replies[2]({ mode: "uart", chipModel: "WL83", flashUuid: uuid });
    await expect(dialog).toContainText(uuid);
    await expect(dialog).not.toContainText("Old device");
    expect(
      await dialog.evaluate((el) => el.scrollWidth <= el.clientWidth),
    ).toBe(true);
    await page.evaluate(async () => {
      const url = "/src/stores/flash.ts";
      const { useFlashStore } = await import(url);
      useFlashStore().selectedSerialPort = "auto";
    });
    await expect(dialog).toBeHidden();
    await expect(page.locator("body")).not.toContainText(uuid);
    await action.click();
    await expect.poll(() => requests[3]?.port).toBe("auto");
    replies[3]("usbFailed");
    await expect(dialog).toContainText(
      locale === "en" ? "direct USB connection" : "USB 直连",
    );
    await page.keyboard.press("Escape");
    await page.locator(".ops-tabs").getByRole("tab").last().click();
    await expect(action).toHaveCount(0);
    expect(requests).toHaveLength(4);
  });
}

test("legacy serve rejects device info without keeping the USB target busy", async ({
  page,
}) => {
  await page.addInitScript(() =>
    localStorage.setItem("tyutool-locale", "zh-CN"),
  );
  let attempts = 0;
  await page.routeWebSocket(/^ws:\/\/127\.0\.0\.1:9527\/?$/, (socket) => {
    socket.onMessage((raw) => {
      const req = JSON.parse(String(raw));
      if (req.type === "list_ports")
        socket.send(JSON.stringify({ type: "ports", ports: [] }));
      if (req.type === "jieli_device_info") {
        attempts++;
        socket.send(
          JSON.stringify({
            type: "error",
            message:
              "unknown variant `jieli_device_info`, expected one of `list_ports`, `probe_chip` at line 1 column 27",
          }),
        );
      }
    });
  });
  await page.goto("/flash");
  await page.locator("#chip-select").click();
  await page.getByRole("option", { name: "JieLi WL82 (USB)" }).click();
  const action = page.getByRole("button", { name: "设备信息" });
  for (const attempt of [1, 2]) {
    await action.click();
    await expect(page.getByRole("dialog")).toContainText("pnpm run dev:web");
    await page.keyboard.press("Escape");
    await expect(action).toBeEnabled();
    expect(attempts).toBe(attempt);
  }
});
