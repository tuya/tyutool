import { test, expect, type Page } from "playwright/test";
import { openUi } from "./helpers/serial-log";
import { readFile } from "node:fs/promises";

async function connect(
  page: Page,
  selectedPort?: string,
  listPorts: () => unknown[] = () => ["COM7", "COM8"],
) {
  const writes: { port: string; bytes: number[] }[] = [];
  const opened: string[] = [];
  let fail = false;
  const peers = new Map<string, (frame: object) => void>();
  await page.setViewportSize({ width: 1024, height: 680 });
  await page.routeWebSocket(/:9527\/?$/, (ws) => {
    let port = "";
    const send = (frame: object) => ws.send(JSON.stringify(frame));
    ws.onMessage((message) => {
      const m = JSON.parse(String(message));
      switch (m.type) {
        case "list_ports":
          send({ type: "ports", ports: listPorts() });
          break;
        case "serial_debug_open":
          port = m.cfg.port;
          opened.push(port);
          peers.set(port, send);
          send({ type: "serial_debug_opened" });
          break;
        case "serial_debug_close":
          peers.delete(port);
          send({ type: "serial_debug_closed" });
          break;
        case "serial_debug_send":
          writes.push({ port, bytes: m.bytes });
          send({
            type: fail ? "error" : "serial_debug_sent",
            message: "write failed",
            request_id: m.request_id,
          });
          break;
        case "serial_debug_session_read_page":
          send({
            type: "serial_debug_session_page",
            request_id: m.request_id,
            page: {
              totalLines: 1,
              start: 0,
              items: [
                {
                  direction: "rx",
                  tsMs: 1000,
                  text: "OK",
                  rawBytes: [79, 75, 13, 10],
                  lineNo: 1,
                },
              ],
              pending: [
                {
                  direction: "rx",
                  tsMs: 2000,
                  text: ">",
                  rawBytes: [62],
                  lineNo: 0,
                },
              ],
            },
          });
          break;
      }
    });
  });
  await page.goto("/serial-debug");
  if (selectedPort) {
    await page.locator("#sd-port").click();
    await page.getByRole("option", { name: selectedPort }).click();
  }
  await page.getByRole("button", { name: "Open", exact: true }).click();
  await expect(page.locator(".conn-status-text")).toHaveText("Connected");
  return {
    writes,
    opened,
    peers,
    fail: () => {
      fail = true;
    },
    rx: (port: string, text: string) =>
      peers.get(port)!({
        type: "serial_debug_chunk",
        chunk: {
          direction: "rx",
          tsMs: 1000,
          bytes: Array.from(new TextEncoder().encode(text)),
        },
      }),
  };
}
test("paused view keeps receiving and both exports include the pending tail", async ({
  page,
}) => {
  const client = await connect(page);
  await page.getByRole("button", { name: "Pause display" }).click();
  client.rx("COM7", "OK\r\n>");
  await expect(page.getByText(/RX 5 B/)).toBeVisible();
  await expect(page.locator(".pane")).not.toContainText("OK");
  await page.locator(".paused-badge").click();
  await expect(page.locator(".pane")).toContainText("OK");
  for (const name of ["Save log", "Save raw RX bytes"]) {
    if (name === "Save raw RX bytes")
      await page.locator(".export-options summary").click();
    const [download] = await Promise.all([
      page.waitForEvent("download"),
      page.getByRole("button", { name, exact: true }).click(),
    ]);
    const data = await readFile(await download.path());
    if (name === "Save log") expect(data.toString()).toMatch(/OK\n.*>$/);
    else expect([...data]).toEqual([79, 75, 13, 10, 62]);
  }
});
test("repeat stops on editing and failed sends retain the draft", async ({
  page,
}) => {
  const client = await connect(page);
  const input = page.locator(".send-bar input[type=text]");
  await input.fill("PING");
  await page.getByRole("button", { name: "Send options", exact: true }).click();
  await page.locator(".send-bar input[min='100']").fill("150");
  await page.getByRole("button", { name: "Repeat send" }).click();
  await expect.poll(() => client.writes.length).toBeGreaterThanOrEqual(3);
  await input.fill("NEXT");
  await expect(page.locator(".send-bar .btn-primary")).toHaveText("Send");
  const count = client.writes.length;
  await page.waitForTimeout(350);
  expect(client.writes).toHaveLength(count);
  client.fail();
  await input.press("Enter");
  await expect(page.locator(".send-bar [role=alert]")).toContainText(
    "write failed",
  );
  await expect(input).toHaveValue("NEXT");
});
test("automatic reconnect retains the chosen port", async ({ page }) => {
  const client = await connect(page);
  await page.getByLabel("Auto-reconnect").check();
  client.peers.get("COM7")!({
    type: "serial_debug_disconnected",
    reason: "test",
  });
  await expect(page.locator(".conn-status-text")).not.toHaveText("Connected");
  await expect(page.locator(".conn-status-text")).toHaveText("Connected", {
    timeout: 6000,
  });
  expect(client.peers.has("COM7")).toBe(true);
});

test("auto-reconnect waits for the original adapter when a port is reused", async ({
  page,
}) => {
  let serial = "adapter-A";
  const client = await connect(page, undefined, () => [
    { path: "COM7", usbVid: 123, usbPid: 456, usbSerial: serial },
  ]);
  await page.getByLabel("Auto-reconnect").check();
  serial = "adapter-B";
  client.peers.get("COM7")!({
    type: "serial_debug_disconnected",
    reason: "unplugged",
  });
  await expect(page.locator(".conn-status-text")).not.toHaveText("Connected");
  const feedback = page.locator("#sd-port-feedback");
  await expect(feedback).toContainText("original adapter on COM7", {
    timeout: 6000,
  });
  await expect(
    page.getByRole("button", { name: "Open", exact: true }),
  ).toBeDisabled();
  expect(client.opened).toEqual(["COM7"]);
  serial = "adapter-A";
  await expect(page.locator(".conn-status-text")).toHaveText("Connected", {
    timeout: 6000,
  });
  expect(client.opened).toEqual(["COM7", "COM7"]);
  await expect(feedback).toHaveCount(0);
});

test("firmware log resizing, expansion and restoration", async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 800 });
  await page.routeWebSocket(/:9527\/?$/, (ws) =>
    ws.onMessage(() => ws.send(JSON.stringify({ type: "ports", ports: [] }))),
  );
  await page.goto("/flash");
  const splitter = page.getByRole("separator", { name: "Resize log panel" });
  const log = page.locator(".aside-log-body");
  const width = () => log.evaluate((el) => el.clientWidth);
  const initial = await width();
  await splitter.press("ArrowLeft");
  await expect.poll(width).toBeGreaterThan(initial);
  const resized = await width();
  await page.getByRole("button", { name: "Expand log" }).click();
  await expect(page.locator(".ops-card")).toBeHidden();
  await expect.poll(width).toBeGreaterThan(resized);
  await page.getByRole("button", { name: "Restore layout" }).click();
  await expect.poll(width).toBe(resized);
});

test("quick commands preserve drafts and send exact bytes only to the selected port", async ({
  page,
}, testInfo) => {
  const { writes, peers } = await connect(page);
  const input = page.locator(".send-bar input[type=text]");
  await input.fill("unsent");
  await page.getByRole("button", { name: "Quick commands" }).click();
  const panel = page.locator(".quick");
  const dialog = panel.locator("dialog:not(.timer-dialog)");
  const add = async (name: string, text: string, hex = false) => {
    await panel.getByRole("button", { name: /Add command/ }).click();
    await dialog.getByLabel("Command name").fill(name);
    await dialog.getByLabel("Group").fill("System");
    await dialog.locator("textarea").fill(text);
    if (hex) {
      await dialog.locator("select").first().selectOption("hex");
      await dialog.locator("input[type=checkbox]").check();
    } else await dialog.locator("select").last().selectOption("LF");
    await dialog.getByRole("button", { name: "Save" }).click();
    await expect(dialog).not.toBeVisible();
  };
  await add("Status", "AT");
  await add("Frame", "55 AA", true);
  const triggers = panel.locator(".trigger");
  await triggers.first().click();
  await expect
    .poll(() => writes)
    .toEqual([{ port: "COM7", bytes: [65, 84, 10] }]);
  await expect(input).toHaveValue("unsent");
  await panel.locator(".grip").last().dragTo(triggers.first());
  await expect(triggers.first()).toHaveText("Frame");
  await triggers.first().click();
  await expect(dialog).toContainText("COM7");
  expect(writes).toHaveLength(1);
  await dialog.getByRole("button", { name: "Send" }).click();
  await expect
    .poll(() => writes[1])
    .toEqual({ port: "COM7", bytes: [85, 170] });
  await expect(input).toHaveValue("unsent");
  await expect(triggers.first()).toHaveText("Frame");
  await expect(input).toBeInViewport();
  await page.screenshot({ path: testInfo.outputPath("quick.png") });
  await triggers.first().click();
  peers.get("COM7")!({ type: "serial_debug_disconnected", message: "lost" });
  await expect(dialog).not.toBeVisible();
  await page.getByRole("button", { name: "Collapse quick commands" }).click();
  await page.getByRole("button", { name: "Quick commands" }).click();
  await expect(triggers.first()).toBeDisabled();
  expect(writes).toHaveLength(2);
});

test("quick commands reuse history favorites and validate copies before saving", async ({
  page,
}) => {
  const { writes } = await connect(page);
  const input = page.locator(".send-bar input[type=text]");
  await input.fill("AT");
  await input.press("Enter");
  await expect(input).toHaveValue("");
  await page.locator(".history-wrap > button").click();
  const history = page.locator(".history-dropdown");
  await history.getByRole("button", { name: "Favorite", exact: true }).click();
  await page.keyboard.press("Escape");
  await page.getByRole("button", { name: "Quick commands" }).click();
  const panel = page.locator(".quick");
  await panel.locator(".trigger").click({ button: "right" });
  const dialog = panel.locator("dialog:not(.timer-dialog)");
  await dialog.getByRole("button", { name: "Copy as new" }).click();
  await dialog.getByRole("button", { name: "Save" }).click();
  await expect(dialog.getByRole("alert")).toBeVisible();
  await dialog.getByLabel("Group").fill("Network");
  await dialog.getByLabel("Command data").fill("AT+NET");
  await dialog.getByRole("button", { name: "Save" }).click();
  await panel
    .getByRole("combobox", { name: "Group", exact: true })
    .selectOption("Network");
  await expect(panel.locator(".trigger")).toHaveText("AT+NET");
  await panel.locator(".trigger").click({ button: "right" });
  await dialog.getByRole("button", { name: "Unfavorite" }).click();
  await expect(panel.locator(".trigger")).toHaveText("AT");
  expect(writes).toHaveLength(1);
});

test("delayed sends keep the draft, stop on edit and respect a repeat count", async ({
  page,
}) => {
  const { writes } = await connect(page);
  const input = page.locator(".send-bar input[type=text]");
  await input.fill("AT");
  await page.getByRole("button", { name: "Send options" }).click();
  const controls = page.locator(".send-bar .timer-controls");
  const delay = controls.locator("input").first();
  const once = controls.getByRole("button", { name: /Send once/ });
  await delay.fill("99");
  await expect(once).toBeDisabled();
  await delay.fill("500");
  await once.click();
  expect(writes).toHaveLength(0);
  await expect
    .poll(() => writes)
    .toEqual([{ port: "COM7", bytes: [65, 84, 13, 10] }]);
  await expect(input).toHaveValue("AT");
  await once.click();
  await input.fill("B");
  await page.waitForTimeout(600);
  expect(writes).toHaveLength(1);
  await delay.fill("150");
  await controls.locator("input").last().fill("3");
  await controls.getByText("Repeat send").click();
  await expect.poll(() => writes.length).toBe(4);
  await expect(once).toBeEnabled();
  await page.waitForTimeout(300);
  expect(writes.slice(1)).toEqual(
    Array(3).fill({ port: "COM7", bytes: [66, 13, 10] }),
  );
});

test("timed favorite uses the chosen port, requires approval and stops on disconnect", async ({
  page,
}, info) => {
  const { writes, peers } = await connect(page, "COM8");
  await page.evaluate(async () => {
    const { useSerialDebugStore } = await import(
      "/src/stores/" + "serial-debug.ts"
    );
    useSerialDebugStore().sendHistory = [
      {
        name: "Frame",
        favorite: true,
        mode: "hex",
        text: "55 AA",
        appendCrlf: false,
        sendCount: 0,
        lastSentAt: null,
        confirmSend: true,
      },
    ];
  });
  await page.getByRole("button", { name: "Quick commands" }).click();
  const dialog = page.locator(".timer-dialog");
  await page.getByRole("button", { name: "Schedule send" }).click();
  await expect(dialog).toContainText("COM8");
  await dialog.locator("select").selectOption({ index: 1 });
  const start = dialog.getByText("Repeat send");
  await expect(start).toBeDisabled();
  await dialog.getByRole("checkbox").check();
  await dialog.locator("input[type=number]").first().fill("200");
  await page.screenshot({ path: info.outputPath("schedule.png") });
  await start.click();
  await expect.poll(() => writes.length).toBeGreaterThanOrEqual(2);
  peers.get("COM8")!({ type: "serial_debug_disconnected", message: "lost" });
  await expect(page.getByRole("button", { name: "Stop timer" })).toHaveCount(0);
  const n = writes.length;
  await page.waitForTimeout(450);
  expect(writes).toEqual(Array(n).fill({ port: "COM8", bytes: [85, 170] }));
});

test("stopping or leaving serial debug cancels a pending timer", async ({
  page,
}) => {
  const { writes } = await connect(page);
  await page.locator(".send-bar input[type=text]").fill("AT");
  await page.getByRole("button", { name: "Send options" }).click();
  const once = page.getByRole("button", { name: "Send once after delay" });
  await once.click();
  await page.getByRole("button", { name: "Stop timer" }).click();
  await once.click();
  await page.evaluate(async () => {
    const url = "/src/router/index.ts";
    const { router } = await import(url);
    await router.push("/toolbox");
  });
  await expect(page.locator('[data-tool-id="batch-flash-auth"]')).toBeVisible();
  await page.waitForTimeout(1100);
  expect(writes).toHaveLength(0);
});

for (const locale of ["zh-CN", "en"]) {
  test(`compact send layout keeps favorites in a single panel at minimum size (${locale})`, async ({
    page,
  }, info) => {
    await page.setViewportSize({ width: 1024, height: 680 });
    await openUi(page, "/serial-debug", locale, ["COM7", "COM8"]);
    await page.evaluate(async (locale) => {
      const { useSerialDebugStore } = await import(
        "/src/stores/" + "serial-debug.ts"
      );
      const { useSettingsStore } = await import("/src/stores/" + "settings.ts");
      useSettingsStore().setTheme(locale === "en" ? "dark" : "light");
      const store = useSerialDebugStore();
      store.sendHistory = Array.from({ length: 8 }, (_, i) => ({
        name: (locale === "en" ? "Command " : "调试命令 ") + (i + 1),
        text: "AT" + i,
        group: "System",
        favorite: true,
        mode: "ascii",
        appendCrlf: true,
        lastSentAt: null,
        sendCount: 0,
      }));
    }, locale);
    await page
      .getByRole("button", {
        name: locale === "en" ? "Quick commands" : "快捷指令",
        exact: true,
      })
      .click();
    await page.locator(".send-bar input[type=text]").fill("free");
    await page.locator(".send-bar .options").click();
    await expect(page.locator(".quick .trigger")).toHaveCount(8);
    await expect(
      page.getByRole("button", { name: /Second port|第二串口/ }),
    ).toHaveCount(0);
    await expect(
      page.locator(".quick").getByRole("combobox", { name: /Send to|发送至/ }),
    ).toHaveCount(0);
    await expect(page.locator(".send-bar")).not.toContainText(
      locale === "en" ? "Command 1" : "调试命令 1",
    );
    await expect(page.locator(".timer-controls:visible")).toHaveCount(1);
    await expect(page.locator(".timer-controls:visible")).toBeInViewport({
      ratio: 1,
    });
    const layout = await page.locator(".composer").evaluate((el) => {
      const rects = Array.from(el.children).map((e) =>
        e.getBoundingClientRect(),
      );
      return {
        overflow: el.scrollWidth > el.clientWidth,
        heights: new Set(rects.map((r) => r.height)).size,
        rows: new Set(rects.map((r) => r.top)).size,
      };
    });
    expect(layout).toEqual({ overflow: false, heights: 1, rows: 1 });
    await page.screenshot({
      path: info.outputPath("compact-" + locale + ".png"),
    });
  });
}

test("a running schedule blocks profile changes and does not resume after reconnect", async ({
  page,
}) => {
  const { peers, writes } = await connect(page);
  await page.getByLabel("Auto-reconnect").check();
  await page.locator(".send-bar input[type=text]").fill("TEST");
  await page.getByRole("button", { name: "Send options" }).click();
  await page.locator(".send-bar .timer-controls input").first().fill("200");
  await page.getByRole("button", { name: "Repeat send" }).click();
  await expect.poll(() => writes.length).toBeGreaterThan(0);
  await page.locator(".project-switch").click();
  const dialog = page.locator("dialog.projects");
  await expect(dialog.getByRole("alert")).toContainText("close open ports");
  await dialog.getByRole("button", { name: /Save as project/ }).click();
  await dialog.locator("#project-name").fill("Blocked");
  await expect(
    dialog.getByRole("button", { name: "Save and switch" }),
  ).toBeDisabled();
  await page.keyboard.press("Escape");
  await expect(dialog).toBeHidden();
  peers.get("COM7")!({ type: "serial_debug_disconnected", reason: "test" });
  await expect(page.getByRole("button", { name: "Stop timer" })).toHaveCount(0);
  const count = writes.length;
  await expect(page.locator(".conn-status-text")).toHaveText("Connected", {
    timeout: 6000,
  });
  await page.waitForTimeout(450);
  expect(writes).toHaveLength(count);
});

test("closing the debug port releases the project switch lock", async ({
  page,
}) => {
  const { peers } = await connect(page);
  const trigger = page.locator(".project-switch");
  const dialog = page.locator("dialog.projects");
  await trigger.click();
  await expect(dialog.getByRole("alert")).toContainText("close open ports");
  await page.keyboard.press("Escape");
  await page.getByRole("button", { name: "Close", exact: true }).click();
  await expect.poll(() => peers.size).toBe(0);
  await trigger.click();
  await expect(dialog).toBeVisible();
  await expect(dialog.getByRole("alert")).toHaveCount(0);
});
