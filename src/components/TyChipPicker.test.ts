// @vitest-environment happy-dom
import { createPinia, setActivePinia } from "pinia";
import { createApp, defineComponent, h, nextTick, ref } from "vue";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const { probeChipMock } = vi.hoisted(() => ({
  probeChipMock: vi.fn(),
}));

vi.mock("vue-i18n", () => ({
  useI18n: () => ({
    t: (key: string, params?: Record<string, unknown>) => {
      const map: Record<string, string> = {
        "flash.chips.t5ai": "T5AI",
        "flash.chips.t3": "T3",
        "flash.chips.t2": "T2",
        "flash.chips.t1": "T1",
        "flash.chips.t9": "T9",
        "flash.chips.bk7231n": "BK7231N",
        "flash.chips.esp32": "ESP32",
        "flash.chips.esp32c3": "ESP32-C3",
        "flash.chips.esp32c6": "ESP32-C6",
        "flash.chips.esp32p4": "ESP32-P4",
        "flash.chips.esp32s3": "ESP32-S3",
        "flash.chips.gd32vw553": "GD32VW553",
        "flash.chips.jieli-wl82": "JieLi WL82 (USB)",
        "flash.chips.jieli-wl83": "JieLi WL83 (USB)",
        "flash.chips.ln882h": "LN882H",
        "flash.chips.rtl8711daf": "RTL8711DAF",
        "flash.chips.other": "Other (Auth Only)",
        "chipPicker.searchPlaceholder": "Search chip…",
        "chipPicker.searchAria": "Search chip platforms",
        "chipPicker.clearSearch": "Clear search",
        "chipPicker.detect": "Detect",
        "chipPicker.detecting": "Detecting…",
        "chipPicker.detectTooltip": "Probe device",
        "chipPicker.probeConfirmed": `Confirmed ${params?.chip ?? ""}`,
        "chipPicker.probePortBusy": "Port busy",
        "chipPicker.probePortBusyDetail": `Busy (${params?.holder ?? ""})`,
        "chipPicker.probeFlashHint": `${params?.size} MiB suggests ${params?.chip}`,
        "chipPicker.probeNarrowed": "Possible matches:",
        "chipPicker.probeNotFound": "No chip detected",
        "chipPicker.firmwareDetected": `Firmware matches ${params?.chip ?? ""}`,
        "chipPicker.filenameHint": `Filename suggests ${params?.chip ?? ""}`,
        "chipPicker.usbNarrowed": "Espressif USB:",
        "chipPicker.switchAction": "Switch",
        "chipPicker.recent": "Recent",
        "chipPicker.noMatches": `No match for ${params?.query ?? ""}`,
        "chipPicker.browseAll": "Browse all",
        "chipPicker.groups.tuya": "Tuya T-Series",
        "chipPicker.groups.espressif": "Espressif ESP32",
        "chipPicker.groups.jieli": "JieLi (USB)",
        "chipPicker.groups.other": "Other Platforms",
      };
      return map[key] ?? key;
    },
  }),
}));

vi.mock("@/runtime", () => ({
  isTauriRuntime: () => false,
}));

vi.mock("@/transport/ws-transport", () => ({
  wsTransport: {
    probeChip: probeChipMock,
  },
}));

import TyChipPicker from "./TyChipPicker.vue";

async function flush(): Promise<void> {
  await new Promise<void>((resolve) => setTimeout(resolve, 0));
  await nextTick();
}

function mountPicker(propsInit: Record<string, unknown> = {}) {
  const host = document.createElement("div");
  document.body.appendChild(host);
  const modelValue = ref<string>(String(propsInit.modelValue ?? "t5ai"));
  const extraProps = ref<Record<string, unknown>>({ ...propsInit });

  const Root = defineComponent({
    setup() {
      return () =>
        h(TyChipPicker, {
          ...extraProps.value,
          modelValue: modelValue.value,
          "onUpdate:modelValue": (v: string) => {
            modelValue.value = v;
          },
        });
    },
  });

  const app = createApp(Root);
  app.component("FontAwesomeIcon", { template: "<i />" });
  app.mount(host);
  return {
    host,
    modelValue,
    extraProps,
    unmount: () => {
      app.unmount();
      host.remove();
    },
  };
}

describe("TyChipPicker", () => {
  beforeEach(() => {
    setActivePinia(createPinia());
    localStorage.clear();
    probeChipMock.mockReset();
    Element.prototype.scrollIntoView = vi.fn();
  });

  afterEach(() => {
    document.body.innerHTML = "";
    localStorage.clear();
  });

  it("opens grouped listbox, keeps role=option names unique, and selects via search + Enter", async () => {
    const mounted = mountPicker({ id: "chip-select", modelValue: "t5ai" });
    try {
      const trigger =
        mounted.host.querySelector<HTMLButtonElement>("#chip-select")!;
      expect(trigger.textContent?.trim()).toBe("T5AI");
      trigger.click();
      await flush();

      const options = Array.from(
        document.body.querySelectorAll<HTMLElement>('[role="option"]'),
      );
      expect(options).toHaveLength(17);
      // Primary accessible name inside option is the chip label (match hints and specs are aria-hidden)
      const t1Option = options.find(
        (el) => el.querySelector(".ty-chip-row-name")?.textContent === "T1",
      );
      expect(t1Option).toBeTruthy();

      // Search by module silkscreen and select with Enter
      const input = document.body.querySelector<HTMLInputElement>(
        ".ty-chip-search-input",
      )!;
      input.value = "CB3S";
      input.dispatchEvent(new Event("input", { bubbles: true }));
      await flush();

      const filtered = document.body.querySelectorAll('[role="option"]');
      expect(filtered).toHaveLength(1);
      expect(filtered[0].querySelector(".ty-chip-row-name")?.textContent).toBe(
        "BK7231N",
      );

      input.dispatchEvent(
        new KeyboardEvent("keydown", { key: "Enter", bubbles: true }),
      );
      await flush();
      expect(mounted.modelValue.value).toBe("bk7231n");
      expect(trigger.getAttribute("aria-expanded")).toBe("false");

      // Re-opening displays Recent pill outside the listbox (still 16 role=option nodes)
      trigger.click();
      await flush();
      expect(trigger.getAttribute("aria-expanded")).toBe("true");
      expect(document.body.querySelectorAll('[role="option"]')).toHaveLength(
        17,
      );
      const recentPills = document.body.querySelectorAll(
        ".ty-chip-recent-bar button",
      );
      expect(recentPills).toHaveLength(1);
      expect(recentPills[0].textContent?.trim()).toBe("BK7231N");
    } finally {
      mounted.unmount();
    }
  });

  it("stops Escape propagation so an outer modal stays open, and offers Browse all on 0 matches", async () => {
    const outerEsc = vi.fn();
    document.body.addEventListener("keydown", outerEsc);
    const mounted = mountPicker({ id: "chip-select", modelValue: "t5ai" });
    try {
      mounted.host.querySelector<HTMLButtonElement>("#chip-select")!.click();
      await flush();

      const input = document.body.querySelector<HTMLInputElement>(
        ".ty-chip-search-input",
      )!;
      input.value = "nonexistent-module-999";
      input.dispatchEvent(new Event("input", { bubbles: true }));
      await flush();

      expect(document.body.querySelectorAll('[role="option"]')).toHaveLength(0);
      const browseAll =
        document.body.querySelector<HTMLButtonElement>(".ty-chip-empty-btn")!;
      browseAll.click();
      await flush();
      expect(document.body.querySelectorAll('[role="option"]')).toHaveLength(
        17,
      );

      // Escape closes the popover without letting the event reach outer listeners
      document.body
        .querySelector(".ty-chip-panel")!
        .dispatchEvent(
          new KeyboardEvent("keydown", { key: "Escape", bubbles: true }),
        );
      await flush();
      expect(
        mounted.host
          .querySelector<HTMLButtonElement>("#chip-select")!
          .getAttribute("aria-expanded"),
      ).toBe("false");
      expect(outerEsc).not.toHaveBeenCalled();
    } finally {
      document.body.removeEventListener("keydown", outerEsc);
      mounted.unmount();
    }
  });

  it.each([
    [4, "t3", "t5ai", "T3"],
    [8, "t5ai", "t3", "T5AI"],
  ] as const)(
    "suggests a chip for %i MiB but lets the user choose either",
    async (size, first, second, label) => {
      const m = mountPicker({
        modelValue: "t1",
        detectable: true,
        probePort: "COM4",
      });
      try {
        probeChipMock.mockResolvedValueOnce({
          status: "narrowed",
          candidates: [first, second],
          flashHintMib: size,
          method: "beken-rom",
        });
        m.host.querySelector("button")!.click();
        await flush();
        document
          .querySelector<HTMLButtonElement>(".ty-chip-detect-btn")!
          .click();
        await flush();
        const banner = document.querySelector(".ty-chip-context-banner")!;
        expect(banner.textContent).toContain(`${size} MiB suggests ${label}`);
        expect(m.modelValue.value).toBe("t1");
        const choices = banner.querySelectorAll<HTMLButtonElement>("button");
        expect(choices[0].textContent?.trim()).toBe(label);
        choices[1].click();
        expect(m.modelValue.value).toBe(second);
      } finally {
        m.unmount();
      }
    },
  );

  it("handles opt-in Detect results (Detected, Narrowed, NotFound) and suggestion switch", async () => {
    const mounted = mountPicker({
      id: "chip-select",
      modelValue: "t5ai",
      detectable: true,
      probePort: "COM5",
      suggestedChip: { chipId: "esp32s3", confidence: "high" },
    });
    try {
      const trigger =
        mounted.host.querySelector<HTMLButtonElement>("#chip-select")!;
      trigger.click();
      await flush();

      // Firmware suggestion banner is visible and switches in 1 click
      const switchBtn = document.body.querySelector<HTMLButtonElement>(
        ".ty-chip-banner-action",
      )!;
      expect(switchBtn.textContent?.trim()).toBe("Switch");

      // Narrowed probe result renders clickable candidate pills
      probeChipMock.mockResolvedValueOnce({
        status: "narrowed",
        chipId: null,
        candidates: ["bk7231n", "t2"],
        method: "beken-rom",
        detail: "BK7231N/T2",
      });
      document.body
        .querySelector<HTMLButtonElement>(".ty-chip-detect-btn")!
        .click();
      await flush();
      const pills = Array.from(
        document.body.querySelectorAll<HTMLButtonElement>(
          ".ty-chip-context-banner .ty-chip-pill",
        ),
      );
      expect(pills.map((p) => p.textContent?.trim())).toEqual([
        "BK7231N",
        "T2",
      ]);

      // NotFound shows actionable fallback text
      probeChipMock.mockResolvedValueOnce({
        status: "notFound",
        chipId: null,
        candidates: [],
        method: null,
        detail: null,
      });
      document.body
        .querySelector<HTMLButtonElement>(".ty-chip-detect-btn")!
        .click();
      await flush();
      expect(
        document.body.querySelector(".ty-chip-context-banner")?.textContent,
      ).toContain("No chip detected");

      // Detected switches chip and closes popover
      probeChipMock.mockResolvedValueOnce({
        status: "detected",
        chipId: "esp32c3",
        candidates: [],
        method: "esp-rom",
        detail: "ESP32-C3",
      });
      document.body
        .querySelector<HTMLButtonElement>(".ty-chip-detect-btn")!
        .click();
      await flush();
      expect(mounted.modelValue.value).toBe("esp32c3");
      expect(trigger.getAttribute("aria-expanded")).toBe("false");
    } finally {
      mounted.unmount();
    }
  });

  it.each(["manual", "port", "reopen", "unmount"])(
    "ignores a late probe after %s",
    async (change) => {
      const m = mountPicker({ detectable: true, probePort: "COM4" });
      let finish!: (result: unknown) => void;
      probeChipMock.mockReturnValueOnce(
        new Promise((resolve) => {
          finish = resolve;
        }),
      );
      const trigger = m.host.querySelector("button")!;
      trigger.click();
      await flush();
      document.querySelector<HTMLButtonElement>(".ty-chip-detect-btn")!.click();
      await flush();
      expect(probeChipMock).toHaveBeenCalledWith("COM4");
      if (change === "manual") {
        Array.from(document.querySelectorAll('[role="option"]'))
          .find(
            (el) => el.querySelector(".ty-chip-row-name")?.textContent === "T1",
          )!
          .dispatchEvent(new MouseEvent("mousedown", { bubbles: true }));
        expect(m.modelValue.value).toBe("t1");
      } else if (change === "port") m.extraProps.value.probePort = "COM5";
      else if (change === "reopen") {
        trigger.click();
        await flush();
        trigger.click();
      } else m.unmount();
      await flush();
      finish({ status: "detected", chipId: "t3", candidates: [] });
      await flush();
      await flush();
      if (change !== "unmount") m.unmount();
      expect(m.modelValue.value).toBe(change === "manual" ? "t1" : "t5ai");
      expect(JSON.stringify(localStorage)).not.toContain("t3");
    },
  );
});
