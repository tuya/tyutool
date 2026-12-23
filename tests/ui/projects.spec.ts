import { mkdir, writeFile } from "node:fs/promises";
import { expect, test, type Page } from "playwright/test";
import { openUi } from "./helpers/serial-log";
test("project switch restores independent flash and serial settings across reload", async ({
  page,
}, info) => {
  await page.setViewportSize({ width: 1320, height: 820 });
  await openUi(page, "/flash", "zh-CN", ["COM7", "COM8"]);
  const trigger = page.locator(".project-switch");
  const dialog = page.locator("dialog.projects");
  const button = (name: string) =>
    dialog.getByRole("button", { name, exact: true });
  await expect(trigger).toBeEnabled();
  await page.evaluate(async () => {
    const flash = "/src/stores/flash.ts",
      sd = "/src/stores/serial-debug.ts";
    const f = (await import(flash)).useFlashStore();
    const s = (await import(sd)).useSerialDebugStore();
    f.selectedSerialPort = "COM7";
    f.selectedBaudRate = 921600;
    s.port = "COM8";
    s.baudRate = 115200;
    f.authorizeUuid = "private-uuid";
    f.authorizeAuthKey = "private-key";
    f.rememberAuth = true;
  });
  for (const [i, name, kib] of [
    [0, "bootloader.bin", 256],
    [1, "application.bin", 3072],
    [2, "resources.bin", 2048],
  ] as const) {
    if (i) await page.getByRole("button", { name: /添加烧录分段/ }).click();
    const chooser = page.waitForEvent("filechooser");
    await page
      .locator(".segment-layout:visible .ops-browse-btn")
      .nth(i)
      .click();
    await (
      await chooser
    ).setFiles({
      name,
      mimeType: "application/octet-stream",
      buffer: Buffer.alloc(kib * 1024, 23),
    });
    await expect(page.locator(".flash-map .region")).toHaveCount(i + 1);
  }
  async function create(name: string) {
    await trigger.click();
    await dialog.getByRole("button", { name: /另存为项目/ }).click();
    await dialog.locator("#project-name").fill(name);
    await button("保存并使用").click();
    await expect(trigger).toContainText(name);
    await expect(dialog).toBeHidden();
  }
  await create("AI 语音助手");
  await expect(page.locator(".flash-map")).toContainText("检查通过");
  await page.evaluate(async () => {
    const flash = "/src/stores/flash.ts",
      sd = "/src/stores/serial-debug.ts";
    const f = (await import(flash)).useFlashStore();
    const s = (await import(sd)).useSerialDebugStore();
    f.selectedBaudRate = 460800;
    s.baudRate = 230400;
  });
  await trigger.click();
  await dialog
    .getByRole("button", { name: /自由模式/ })
    .first()
    .click();
  await button("切回自由模式").click();
  await expect(trigger).toContainText("自由模式");
  await expect(page.locator(".flash-map")).toContainText("检查通过");
  await page.evaluate(async () => {
    const url = "/src/stores/flash.ts";
    const f = (await import(url)).useFlashStore();
    f.selectedChipId = "t1";
    f.flashSegments = [
      {
        id: "t1",
        startAddr: "0x00000000",
        endAddr: "0x00000000",
        firmwarePath: "",
        firmwareFile: null,
      },
    ];
  });
  await create("智能温控器");
  await trigger.click();
  await dialog.getByRole("button", { name: /AI 语音助手/ }).click();
  await expect(dialog).toContainText("460800");
  await expect(dialog).toContainText("230400");
  await page.mouse.move(0, 0);
  await page.screenshot({
    path: info.outputPath("projects.png"),
    animations: "disabled",
  });
  await button("切换项目").click();
  await expect(dialog).toBeHidden();
  await expect(page.locator(".flash-map .region")).toHaveCount(3);
  await page.reload();
  await expect(trigger).toContainText("AI 语音助手");
  const raw = await page.evaluate(() =>
    localStorage.getItem("tyutool-projects-v1"),
  );
  expect(raw).not.toContain("private-");
  await expect(page.locator(".flash-map")).toContainText("重新选择");
  await trigger.click();
  await expect(dialog).toContainText("230400");
  await button("删除项目").click();
  await button("删除项目").click();
  await expect(trigger).toContainText("自由模式");
  await expect(dialog.locator(".list")).not.toContainText("AI 语音助手");
});

test("project JSON, editing, search and keyboard dismissal on the serial page", async ({
  page,
}) => {
  await page.setViewportSize({ width: 1024, height: 680 });
  await openUi(page, "/serial-debug", "en", ["COM7"]);
  const trigger = page.locator(".project-switch");
  const dialog = page.locator("dialog.projects");
  const button = (name: string) =>
    dialog.getByRole("button", { name, exact: true });
  await trigger.click();
  await dialog.getByRole("button", { name: /Save as project/ }).click();
  await page.locator("#project-name").fill("Sensor");
  await button("Save and switch").click();
  await expect(trigger).toHaveText("Sensor");
  await trigger.click();
  await button("Edit project").click();
  await page.locator("#project-name").fill("Sensor v2");
  await button("Save").click();
  await expect(trigger).toHaveText("Sensor v2");
  const downloading = page.waitForEvent("download");
  await button("Export JSON").click();
  const file = await downloading;
  await dialog.locator('input[type="file"]').setInputFiles(await file.path());
  await button("Save").click();
  await expect(dialog.getByRole("alert")).toContainText("unique");
  await page.locator("#project-name").fill("Bench");
  await button("Save").click();
  await dialog.getByRole("searchbox").fill("bench");
  await expect(dialog.locator(".list")).not.toContainText("Sensor v2");
  await button("Switch project").click();
  await expect(trigger).toHaveText("Bench");
  await trigger.click();
  await page.keyboard.press("Escape");
  await expect(dialog).toHaveCount(0);
  await expect(trigger).toBeFocused();
});

test("Windows desktop preserves WSL paths across projects and verifies the restored image before flashing", async ({
  page,
}, info) => {
  await page.setViewportSize({ width: 1320, height: 820 });
  await openUi(page, "/serial-debug", "zh-CN", ["COM7"]);
  await expect(page.locator(".project-switch")).toBeEnabled();
  const expected =
    "\\\\wsl.localhost\\Ubuntu-24.04\\home\\dev\\语音 助手\\QIO.bin";
  await page.evaluate(
    ({ expected }) => {
      Object.defineProperty(navigator, "platform", { value: "Win32" });
      const state = {
        online: true,
        folders: [] as string[],
        hash: "a".repeat(64),
        path: "",
        inspected: "",
        store: "",
      };
      Object.assign(window, {
        testWsl: state,
        __TAURI_INTERNALS__: {
          transformCallback: () => 1,
          invoke: async (
            command: string,
            args: {
              options?: { defaultPath: string };
              path?: string;
              value?: string;
              key?: string;
              job?: { segments: { firmwarePath: string }[] };
            },
          ) => {
            if (command === "plugin:path|resolve_directory")
              return "C:\\Users\\dev";
            if (command === "plugin:path|dirname")
              return args.path!.slice(0, args.path!.lastIndexOf("\\"));
            if (command === "plugin:dialog|open") {
              state.folders.push(args.options!.defaultPath);
              return state.folders.length === 2 ? null : expected;
            }
            if (command === "plugin:store|load") return 1;
            if (
              command === "plugin:store|set" &&
              args.key === "tyutool-projects-v1"
            )
              state.store = args.value!;
            if (command === "inspect_firmware") {
              state.inspected = args.path!;
              if (!state.online || args.path !== expected)
                throw Error("unavailable");
              return { size: 3145728, sha256: state.hash, espId: null };
            }
            if (command === "check_port_available_cmd")
              return { available: true };
            if (command === "flash_run")
              state.path = args.job!.segments[0].firmwarePath;
            return null;
          },
        },
      });
    },
    { expected },
  );
  await page.locator('a[href="/flash"]').click();
  const table = page.locator(".segment-layout:visible");
  const browse = table.locator(".ops-browse-btn");
  await expect(page.getByRole("button", { name: /WSL/ })).toHaveCount(0);
  await browse.first().click();
  await expect(table.locator(".segment-path-input").first()).toHaveValue(
    expected,
  );
  await expect(page.locator(".flash-map")).toContainText("检查通过");
  await page.screenshot({
    path: info.outputPath("browse-wsl.png"),
    animations: "disabled",
  });
  await page.getByRole("button", { name: /添加烧录分段/ }).click();
  await page.setViewportSize({ width: 390, height: 760 });
  await browse.nth(1).click();
  const folders = () =>
    page.evaluate(
      () =>
        (window as unknown as { testWsl: { folders: string[] } }).testWsl
          .folders,
    );
  await expect
    .poll(folders)
    .toEqual(["C:\\Users\\dev", expected.slice(0, expected.lastIndexOf("\\"))]);
  await expect(table.locator(".segment-path-input").nth(1)).toHaveValue("");
  await page.setViewportSize({ width: 1320, height: 820 });
  await table.locator("[data-remove-segment]").click();
  await expect(page.locator(".flash-map")).toContainText("检查通过");
  await page.locator(".project-switch").click();
  await page.getByRole("button", { name: /另存为项目/ }).click();
  await page.locator("#project-name").fill("WSL Demo");
  await page.getByRole("button", { name: "保存并使用" }).click();
  await expect(page.locator(".project-switch")).toContainText("WSL Demo");
  const readState = () =>
    page.evaluate(
      () =>
        (
          window as unknown as {
            testWsl: { path: string; store: string; inspected: string };
          }
        ).testWsl,
    );
  expect(
    JSON.parse((await readState()).store).projects[0].flash.flashSegments[0]
      .firmwarePath,
  ).toBe(expected);
  const online = (value: boolean) =>
    page.evaluate((value) => {
      (window as unknown as { testWsl: { online: boolean } }).testWsl.online =
        value;
    }, value);
  await online(false);
  await page.locator(".project-switch").click();
  await page.locator("dialog .list button").first().click();
  await page.getByRole("button", { name: "切回自由模式" }).click();
  const start = page.getByRole("button", { name: "开始烧录", exact: true });
  await expect(page.getByRole("button", { name: "重新检查" })).toBeVisible();
  await expect(start).toBeDisabled();
  await online(true);
  await page.getByRole("button", { name: "重新检查" }).click();
  await expect(start).toBeEnabled();
  await page.locator(".project-switch").click();
  await page.locator("dialog .list button").last().click();
  await expect(page.locator("dialog .segment")).toContainText("Ubuntu-24.04");
  await page.screenshot({
    path: info.outputPath("wsl-project.png"),
    animations: "disabled",
  });
  await page.evaluate(() => {
    (window as unknown as { testWsl: { hash: string } }).testWsl.hash =
      "b".repeat(64);
  });
  await page.getByRole("button", { name: "切换项目", exact: true }).click();
  await expect(page.locator("dialog.projects")).toHaveCount(0);
  await expect(start).toBeDisabled();
  await expect(page.locator(".flash-map")).toContainText("固件已更改");
  await browse.first().click();
  await expect(start).toBeEnabled();
  await start.click();
  await expect.poll(async () => (await readState()).path).toBe(expected);
});

test.describe("serial project isolation", () => {
  test.beforeEach(async ({ page }) => {
    await openUi(page, "/serial-debug", "en", ["COM7", "COM8"]);
    const dialog = page.locator("dialog.projects");
    for (const name of ["Board B", "Board A"]) {
      await page.locator(".project-switch").click();
      await dialog.getByRole("button", { name: /Save as project/ }).click();
      await dialog.locator("#project-name").fill(name);
      await dialog.getByRole("button", { name: "Save and switch" }).click();
      await expect(dialog).toBeHidden();
      await page.evaluate(async (name) => {
        const url = "/src/stores/serial-debug.ts";
        const { useSerialDebugStore } = await import(url);
        const s = useSerialDebugStore();
        s.sendHistory = [1, 2].map((n) => ({
          text: name + "-" + n,
          mode: "ascii",
          appendCrlf: false,
          favorite: true,
          sendCount: 0,
          lastSentAt: null,
          name: "",
          group: name,
          quickOrder: 2 - n,
          confirmSend: true,
        }));
      }, name);
    }
  });

  test("single click previews and double click switches projects or free mode", async ({
    page,
  }) => {
    const trigger = page.locator(".project-switch");
    const dialog = page.locator("dialog.projects");
    const row = (name: string) =>
      dialog.locator(".list").getByRole("button", { name });

    await trigger.click();
    await row("Board B").click();
    await expect(dialog.locator(".detail h3")).toHaveText("Board B");
    await expect(trigger).toHaveText("Board A");
    await row("Board A").dblclick();
    await expect(dialog).toBeVisible();
    await row("Board B").dblclick();
    await expect(dialog).toBeHidden();
    await expect(trigger).toHaveText("Board B");

    await trigger.click();
    await row("Free mode").dblclick();
    await expect(dialog).toBeHidden();
    await expect(trigger).toHaveText("Free mode");
  });

  test("double click cannot switch during firmware inspection", async ({
    page,
  }) => {
    await page.evaluate(async () => {
      const url = "/src/stores/flash.ts";
      (await import(url)).useFlashStore().flashSegments[0].inspecting = true;
    });
    const trigger = page.locator(".project-switch");
    const dialog = page.locator("dialog.projects");
    await trigger.click();
    await dialog.getByRole("button", { name: /Board B/ }).dblclick();
    await expect(
      dialog.getByRole("button", { name: "Switch project" }),
    ).toBeDisabled();
    await expect(trigger).toHaveText("Board A");
  });

  async function switchToB(page: Page) {
    const dialog = page.locator("dialog.projects");
    await page.locator(".project-switch").click();
    await dialog.getByRole("searchbox").fill("Board B");
    await dialog.getByRole("button", { name: "Switch project" }).click();
    await expect(page.locator(".project-switch")).toHaveText("Board B");
    await expect(dialog).toBeHidden();
  }

  for (const key of ["Escape", "ArrowUp"]) {
    test(`${key} cannot restore another project's input`, async ({ page }) => {
      const input = page.locator(".send-bar input[type=text]");
      await input.fill("draft A");
      await input.press("ArrowUp");
      await expect(input).toHaveValue("Board A-1");
      await switchToB(page);
      await expect(input).toHaveValue("");
      await input.press(key);
      await expect(input).toHaveValue(key === "Escape" ? "" : "Board B-1");
      await input.press("Escape");
      await expect(input).toHaveValue("");
      await expect(page.locator(".restore-draft")).toHaveCount(0);
    });
  }

  test("a hidden second port loses its unsent draft on switch", async ({
    page,
  }) => {
    const toggle = page.getByRole("button", { name: "Second port" });
    const draft = page.locator(".aux input:not([type])");
    await toggle.click();
    await draft.fill("A-AUX");
    await toggle.click();
    await switchToB(page);
    await toggle.click();
    await expect(draft).toHaveValue("");
  });

  test("cancel and rename preserve the current project's pending drafts", async ({
    page,
  }) => {
    const input = page.locator(".send-bar input[type=text]");
    await input.fill("pending A");
    await input.press("ArrowUp");
    await page.getByRole("button", { name: "Second port" }).click();
    const aux = page.locator(".aux input:not([type])");
    await aux.fill("pending aux");
    const trigger = page.locator(".project-switch");
    const dialog = page.locator("dialog.projects");
    await trigger.click();
    await dialog.getByRole("searchbox").fill("Board B");
    await dialog.getByRole("button", { name: "Cancel" }).click();
    await trigger.click();
    await dialog.getByRole("button", { name: "Edit project" }).click();
    await dialog.locator("#project-name").fill("Renamed A");
    await dialog.getByRole("button", { name: "Save", exact: true }).click();
    await expect(trigger).toHaveText("Renamed A");
    await dialog.getByRole("button", { name: "Cancel" }).click();
    await expect(dialog).toBeHidden();
    await expect(aux).toHaveValue("pending aux");
    await input.press("Escape");
    await expect(input).toHaveValue("pending A");
  });

  test("switching off-page resets cached drafts, timer options and command groups", async ({
    page,
  }) => {
    const input = page.locator(".send-bar input[type=text]");
    await input.fill("old draft");
    await input.press("ArrowUp");
    await page.getByRole("button", { name: "Quick commands" }).click();
    const commands = page.locator(".quick .trigger");
    await expect(commands).toHaveText(["Board A-2", "Board A-1"]);
    await page.getByRole("button", { name: "Send options" }).click();
    await page.locator(".send-bar .timer-controls input").last().fill("8");
    await page.getByRole("link", { name: "Toolbox" }).click();
    await switchToB(page);
    await page.getByRole("link", { name: "Serial debug" }).click();
    await input.press("Escape");
    await expect(input).toHaveValue("");
    await expect(commands).toHaveText(["Board B-2", "Board B-1"]);
    await page.getByRole("button", { name: "Send options" }).click();
    await expect(
      page.locator(".send-bar .timer-controls input").last(),
    ).toHaveValue("0");
    await page.reload();
    await page.getByRole("button", { name: "Quick commands" }).click();
    await expect(commands).toHaveText(["Board B-2", "Board B-1"]);
    await page.getByRole("button", { name: "Edit command Board B-2" }).click();
    const editor = page.locator(".quick dialog[open]");
    await expect(editor.getByLabel("Group")).toHaveValue("Board B");
    await expect(editor.getByRole("checkbox")).toBeChecked();
  });

  test("deleting the active project discards both drafts in Free mode", async ({
    page,
  }) => {
    const input = page.locator(".send-bar input[type=text]");
    await input.fill("A-only");
    await input.press("ArrowUp");
    await page.getByRole("button", { name: "Second port" }).click();
    const aux = page.locator(".aux input:not([type])");
    await aux.fill("A-aux");
    await page.locator(".project-switch").click();
    const dialog = page.locator("dialog.projects");
    const remove = dialog.getByRole("button", {
      name: "Delete project",
      exact: true,
    });
    await remove.click();
    await remove.click();
    await expect(page.locator(".project-switch")).toHaveText("Free mode");
    await dialog.getByRole("button", { name: "Cancel" }).click();
    await expect(dialog).toBeHidden();
    await input.press("Escape");
    await expect(input).toHaveValue("");
    await expect(aux).toHaveValue("");
    await expect(page.locator(".restore-draft")).toHaveCount(0);
  });
});

test("a successful flash opens the configured debug port and navigates after acknowledgement", async ({
  page,
}, info) => {
  await page.setViewportSize({ width: 1050, height: 680 });
  const opened: { port: string; baudRate: number }[] = [];
  let succeed = false;
  await page.addInitScript(() =>
    localStorage.setItem("tyutool-locale", "zh-CN"),
  );
  await page.routeWebSocket(/^ws:\/\/127\.0\.0\.1:9527\/?$/, (socket) => {
    socket.onMessage((raw) => {
      const frame = JSON.parse(String(raw));
      if (frame.type === "list_ports")
        socket.send(JSON.stringify({ type: "ports", ports: ["COM7", "COM8"] }));
      if (frame.type === "run_job")
        socket.send(
          JSON.stringify({
            type: "progress",
            payload: {
              kind: "done",
              result: succeed
                ? { ok: { elapsed_secs: 1 } }
                : { err: { message: "failed", elapsed_secs: 1 } },
            },
          }),
        );
      if (frame.type === "serial_debug_open") {
        opened.push(frame.cfg);
        socket.send(JSON.stringify({ type: "serial_debug_opened" }));
      }
    });
  });
  await page.goto("/flash");
  const dialog = page.locator("dialog.projects");
  await expect(page.locator(".project-switch")).toBeEnabled();
  await page.evaluate(async () => {
    const url = "/src/stores/flash.ts";
    const f = (await import(url)).useFlashStore();
    f.selectedSerialPort = "COM7";
  });
  const chooser = page.waitForEvent("filechooser");
  await page.locator(".segment-layout:visible .ops-browse-btn").first().click();
  await (
    await chooser
  ).setFiles({
    name: "demo.bin",
    mimeType: "application/octet-stream",
    buffer: Buffer.alloc(4096, 5),
  });
  await expect(page.locator(".flash-map")).toContainText("检查通过");
  await page.locator(".project-switch").click();
  await dialog.getByRole("button", { name: /另存为项目/ }).click();
  await dialog.locator("#project-name").fill("T5AI");
  const folder = info.outputPath("device");
  await mkdir(folder + "/out", { recursive: true });
  await writeFile(folder + "/out/demo.bin", Buffer.alloc(4096, 5));
  await dialog.locator("input[webkitdirectory]").setInputFiles(folder);
  await expect(dialog).toContainText("./out/demo.bin");
  await expect(dialog.getByRole("combobox")).toHaveCount(0);
  await dialog.getByLabel("烧录成功后打开串口").check();
  await dialog.getByRole("combobox").selectOption("COM8");
  await dialog.getByRole("spinbutton").fill("460800");
  await expect(dialog.getByLabel("连接后切换到串口调试页")).toBeInViewport({
    ratio: 1,
  });
  await dialog.screenshot({ path: info.outputPath("post-flash.png") });
  await dialog.getByRole("button", { name: "保存并使用" }).click();
  await expect(dialog).toHaveCount(0);
  const flash = () =>
    page.evaluate(async () => {
      const url = "/src/stores/flash.ts";
      const f = (await import(url)).useFlashStore();
      await f.startOperation("flash");
      return f.operationResult?.status;
    });
  expect(await flash()).toBe("error");
  expect(opened).toEqual([]);
  succeed = true;
  expect(await flash()).toBe("success");
  await expect(page).toHaveURL(/serial-debug/);
  expect(opened).toEqual([
    expect.objectContaining({ port: "COM8", baudRate: 460800 }),
  ]);
});

test("changing the desktop project folder rechecks the relocated firmware", async ({
  page,
}, info) => {
  await openUi(page, "/flash", "zh-CN", ["COM7"]);
  const trigger = page.locator(".project-switch");
  await expect(trigger).toBeEnabled();
  await page.evaluate(async () => {
    let root = "D:\\demo";
    Object.assign(window, {
      __TAURI_INTERNALS__: {
        transformCallback: () => 1,
        invoke: async (
          cmd: string,
          args: { options?: { directory: boolean }; path?: string },
        ) => {
          if (cmd === "plugin:store|load") return 1;
          if (cmd === "plugin:dialog|open") {
            if (args.options?.directory) {
              const selected = root;
              root = "E:\\移动后的项目";
              return selected;
            }
            return "D:\\demo\\out\\app.bin";
          }
          if (cmd === "plugin:path|resolve_directory") return "D:\\";
          if (cmd === "inspect_firmware") {
            if (
              ![
                "D:\\demo\\out\\app.bin",
                "E:\\移动后的项目\\out\\app.bin",
              ].includes(args.path ?? "")
            )
              throw Error("unknown firmware path");
            return { size: 4096, sha256: "a".repeat(64), espId: null };
          }
          return null;
        },
      },
    });
  });
  await page.locator(".segment-layout:visible .ops-browse-btn").first().click();
  await expect(page.locator(".flash-map")).toContainText("检查通过");
  const dialog = page.locator("dialog.projects");
  await trigger.click();
  await dialog.getByRole("button", { name: /另存为项目/ }).click();
  await dialog.locator("#project-name").fill("T5AI");
  await dialog.getByRole("button", { name: "选择目录" }).click();
  await expect(dialog).toContainText("./out/app.bin");
  await dialog.getByRole("button", { name: "保存并使用" }).click();
  await expect(dialog).toHaveCount(0);
  await trigger.click();
  await dialog.getByRole("button", { name: "编辑项目" }).click();
  await dialog.getByRole("button", { name: "更换目录" }).click();
  await expect(dialog).toContainText("E:\\移动后的项目");
  await dialog.getByLabel("烧录成功后打开串口").check();
  await dialog.screenshot({ path: info.outputPath("folder.png") });
  await dialog.getByRole("button", { name: "保存", exact: true }).click();
  await expect(dialog).toContainText("E:\\移动后的项目");
  await page.keyboard.press("Escape");
  await expect(
    page.locator(".segment-layout:visible .segment-path-input").first(),
  ).toHaveValue("E:\\移动后的项目\\out\\app.bin");
  await expect(page.locator(".flash-map")).toContainText("检查通过");
});
