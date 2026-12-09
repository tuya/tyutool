import { computed, type Ref } from "vue";
import { addrRangeErrorMessage } from "./validate-operation";

/**
 * Reactive inline validation for a hex address pair.
 *
 * Returns an empty string when either field is empty (no premature error
 * while the user is still typing). Once both fields are present, it uses the
 * same validation as the read and erase actions.
 */
export function useAddrRangeError(
  start: Ref<string>,
  end: Ref<string>,
  chipId: Ref<string>,
): { message: Ref<string> } {
  const message = computed(() => {
    if (!start.value.trim() || !end.value.trim()) return "";
    return addrRangeErrorMessage(start.value, end.value, chipId.value);
  });

  return { message };
}
