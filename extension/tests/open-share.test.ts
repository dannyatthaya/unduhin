import { describe, expect, it, vi } from "vitest";

import { openShare } from "../src/background/open-share.js";
import type { Inbound, Outbound } from "../src/shared/types.js";

const LINK = "https://dm.terabox.app/sharing/link?surl=abc";

function fakeBridge(reply: Outbound | Error, healthy = true) {
  return {
    isHealthy: () => healthy,
    send: vi.fn(async (_msg: Inbound): Promise<Outbound> => {
      if (reply instanceof Error) throw reply;
      return reply;
    }),
  };
}

describe("openShare", () => {
  it("sends the share page to the app", async () => {
    const bridge = fakeBridge({ type: "ack", id: 0 });
    expect(await openShare(bridge, LINK)).toEqual({ ok: true });
    expect(bridge.send).toHaveBeenCalledWith({ type: "openShare", url: LINK });
  });

  it("sends nothing for a page that is not a share", async () => {
    const bridge = fakeBridge({ type: "ack", id: 0 });
    expect((await openShare(bridge, "https://www.terabox.com/main")).ok).toBe(false);
    expect(bridge.send).not.toHaveBeenCalled();
  });

  it("says so when the app is closed, outdated or gone", async () => {
    const ack: Outbound = { type: "ack", id: 0 };
    const closed = await openShare(fakeBridge(ack, false), LINK);
    const outdated = await openShare(fakeBridge({ type: "error", message: "unknown" }), LINK);
    const gone = await openShare(fakeBridge(new Error("disconnected")), LINK);
    expect([closed, outdated, gone].map((r) => r.error)).toEqual([
      "Unduhin is not running",
      "Update Unduhin to use TeraBox",
      "Could not reach Unduhin",
    ]);
  });
});
