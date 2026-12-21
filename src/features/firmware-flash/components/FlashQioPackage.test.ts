// @vitest-environment happy-dom
import { createApp, h, nextTick, reactive } from "vue";
import { createI18n } from "vue-i18n";
import { afterEach, expect, it, vi } from "vitest";
import en from "@/locales/en.json";
import Package from "./FlashQioPackage.vue";

const { previewQio } = vi.hoisted(() => ({ previewQio: vi.fn() }));
vi.mock("@/runtime", () => ({ isTauriRuntime: () => false }));
vi.mock("@/transport/ws-transport", () => ({ wsTransport: { previewQio } }));
vi.mock("../context", () => ({ useFirmwareFlashContext: () => ctx }));
const ctx = reactive({
  flashBackend: "dfu",
  busy: false,
  onPickFile: vi.fn(),
  flashSegments: [
    { firmwarePath: "test.bin", firmwareFile: new File(["data"], "test.bin") },
  ],
});
const host = document.createElement("div");
const ready = vi.fn();
const app = createApp({ render: () => h(Package, { onReady: ready }) });
afterEach(() => app.unmount());
it("shows one package, refreshes SWD sizes and discards stale previews", async () => {
  let resolveSlow!: (rows: unknown[]) => void;
  const slow = new Promise<unknown[]>((resolve) => {
    resolveSlow = resolve;
  });
  previewQio.mockReturnValueOnce(slow).mockResolvedValueOnce([
    { name: "", address: 0x08700000, bytes: 131072, erase_only: true },
    { name: "boot", address: 0x08000000, bytes: 65536, erase_only: false },
  ]);
  app
    .use(createI18n({ legacy: false, locale: "en", messages: { en } }))
    .mount(host);
  expect(host.textContent).toContain(en.flash.qio.file);
  expect(host.textContent).not.toContain(en.flash.flashSegmentsTitle);
  ctx.flashBackend = "swd";
  await vi.waitFor(() => expect(ready).toHaveBeenLastCalledWith(true));
  expect(previewQio).toHaveBeenLastCalledWith(
    ctx.flashSegments[0].firmwareFile,
    true,
  );
  resolveSlow([]);
  await nextTick();
  await nextTick();
  expect(host.textContent).toContain("0x08000000");
  expect(host.textContent).toContain("64 KiB");
  expect(host.textContent).toContain(en.flash.qio.repair);
  previewQio.mockRejectedValueOnce(new Error("invalid"));
  ctx.flashSegments[0].firmwarePath = "bad.bin";
  await vi.waitFor(() =>
    expect(host.querySelector('[role="alert"]')).toBeTruthy(),
  );
  expect(host.querySelector("table")).toBeNull();
  expect(ready).toHaveBeenLastCalledWith(false);
});
