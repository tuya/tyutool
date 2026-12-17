// @vitest-environment happy-dom
import { createApp, defineComponent } from "vue";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { useSendSchedule, type SendSchedule } from "./useSendSchedule";

let schedule: SendSchedule;
let app: ReturnType<typeof createApp>;
beforeEach(() => {
  vi.useFakeTimers();
  app = createApp(
    defineComponent({
      setup() {
        schedule = useSendSchedule();
        return () => null;
      },
    }),
  );
  app.mount(document.createElement("div"));
});
afterEach(() => {
  app.unmount();
  vi.useRealTimers();
});
it("sends exactly once after the requested delay and supports cancellation", async () => {
  const write = vi.fn().mockResolvedValue(true);
  schedule.start("draft", "COM1", { delay: 500, count: null }, write);
  await vi.advanceTimersByTimeAsync(499);
  expect(write).not.toHaveBeenCalled();
  await vi.advanceTimersByTimeAsync(1);
  expect(write).toHaveBeenCalledTimes(1);
  expect(schedule.active.value).toBeNull();
  schedule.start("draft", "COM1", { delay: 500, count: null }, write);
  schedule.stop();
  await vi.advanceTimersByTimeAsync(2000);
  expect(write).toHaveBeenCalledTimes(1);
});
it("serializes writes and ignores late completions after stop and restart", async () => {
  let resolve!: (ok: boolean) => void;
  const slow = vi.fn(
    () =>
      new Promise<boolean>((done) => {
        resolve = done;
      }),
  );
  schedule.start("quick", "COM8", { delay: 100, count: 0 }, slow);
  await vi.advanceTimersByTimeAsync(500);
  expect(slow).toHaveBeenCalledTimes(1);
  schedule.stop();
  const next = vi.fn().mockResolvedValue(true);
  schedule.start("draft", "COM7", { delay: 150, count: 2 }, next);
  resolve(true);
  await vi.advanceTimersByTimeAsync(600);
  expect(slow).toHaveBeenCalledTimes(1);
  expect(next).toHaveBeenCalledTimes(2);
  expect(schedule.active.value).toBeNull();
});
it("stops an unlimited loop on the first failed write", async () => {
  const write = vi.fn().mockResolvedValueOnce(true).mockResolvedValue(false);
  schedule.start("draft", "COM7", { delay: 100, count: 0 }, write);
  await vi.advanceTimersByTimeAsync(600);
  expect(write).toHaveBeenCalledTimes(2);
  expect(schedule.active.value).toBeNull();
});
