import { it, expect } from "vitest";
import {
  commandBytes,
  saveCommand,
  favorites,
  orderCommands,
} from "./quick-commands";
import { parseSendHistory, recordSendHistory } from "./send-history";
import { MAX_FAVORITE_COMMANDS } from "./constants";
const command = {
  ...recordSendHistory([], "AT", "ascii", false, 1)[0],
  favorite: true,
  group: "System",
  confirmSend: true,
};
it("keeps the panel order, group and confirmation across sends and reloads", () => {
  const other = { ...command, text: "ping" };
  const history = orderCommands([command, other], [other, command]);
  const saved = parseSendHistory(
    JSON.parse(
      JSON.stringify(recordSendHistory(history, "AT", "ascii", false, 2)),
    ),
  );
  expect(saved[0]).toMatchObject({
    ...command,
    sendCount: 2,
    lastSentAt: 2,
    quickOrder: 1,
  });
  expect(favorites(saved).map((e) => e.text)).toEqual(["ping", "AT"]);
});
it("keeps the sent record on payload changes and rejects duplicate buttons", () => {
  const edited = { ...command, text: "AT+STATUS" };
  expect(saveCommand([command], command)).toBe("duplicate");
  expect(saveCommand([command], edited, command)).toMatchObject([
    { text: "AT+STATUS", sendCount: 0, lastSentAt: null },
    { text: "AT", sendCount: 1, favorite: false },
  ]);
  expect(
    saveCommand(
      Array.from({ length: MAX_FAVORITE_COMMANDS }, (_, i) => ({
        ...command,
        text: String(i),
      })),
      command,
    ),
  ).toBe("limit");
});
it("encodes endings independently and never guesses legacy or malformed payloads", () => {
  expect([...commandBytes(command)]).toEqual([65, 84]);
  expect([...commandBytes({ ...command, singleEnding: "CR" })]).toEqual([
    65, 84, 13,
  ]);
  expect([...commandBytes({ ...command, appendCrlf: true })]).toEqual([
    65, 84, 13, 10,
  ]);
  expect(commandBytes(parseSendHistory(["55 AA"])[0])).toHaveLength(0);
  expect(commandBytes({ ...command, mode: "hex", text: "55 A" })).toHaveLength(
    0,
  );
});
