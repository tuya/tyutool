import { onDeactivated, onScopeDispose, ref } from "vue";

export interface Timing {
  delay: number;
  // null sends once after the delay. Zero repeats until stopped.
  count: number | null;
}

export function validTiming({ delay, count }: Timing) {
  return (
    Number.isInteger(delay) &&
    delay >= 100 &&
    delay <= 3600000 &&
    (count === null || (Number.isSafeInteger(count) && count >= 0))
  );
}

export function useSendSchedule() {
  const active = ref<{
    source: "draft" | "quick";
    port: string;
    sent: number;
    name?: string;
    timing: Timing;
  } | null>(null);
  let timer: ReturnType<typeof setTimeout> | undefined;
  function stop() {
    clearTimeout(timer);
    active.value = null;
  }
  function start(
    source: "draft" | "quick",
    port: string,
    timing: Timing,
    write: () => Promise<boolean>,
    name?: string,
  ) {
    if (active.value || !validTiming(timing)) return;
    const { delay, count } = timing;
    active.value = { source, port, name, sent: 0, timing: { ...timing } };
    const job = active.value;
    async function tick() {
      if (active.value !== job) return;
      const ok = await write().catch(() => false);
      // A stopped write may complete after the next job has already started.
      if (active.value !== job) return;
      if (!ok) {
        stop();
        return;
      }
      job.sent++;
      if (count === null || (count > 0 && job.sent >= count)) {
        stop();
        return;
      }
      timer = setTimeout(tick, delay);
    }
    if (count === null) timer = setTimeout(tick, delay);
    else void tick();
  }
  onDeactivated(stop);
  onScopeDispose(stop);
  return { active, stop, start };
}
export type SendSchedule = ReturnType<typeof useSendSchedule>;
