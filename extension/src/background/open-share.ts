// Hands a TeraBox share page to the app, which opens New download and asks
// for the file list. Shared by the popup's button and the right-click menu.

import { log } from "../shared/log.js";
import type { Inbound, Outbound, PopupActionResponse } from "../shared/types.js";
import { shareIdOf } from "./share-resolver.js";

export interface OpenShareBridge {
  isHealthy(): boolean;
  send(msg: Inbound): Promise<Outbound>;
}

export async function openShare(
  bridge: OpenShareBridge,
  url: string,
): Promise<PopupActionResponse> {
  if (shareIdOf(url) === null) return { ok: false, error: "This page is not a TeraBox share" };
  if (!bridge.isHealthy()) return { ok: false, error: "Unduhin is not running" };
  try {
    const reply = await bridge.send({ type: "openShare", url });
    // An older app answers with an error: it does not know this message.
    if (reply.type === "error") return { ok: false, error: "Update Unduhin to use TeraBox" };
    return { ok: true };
  } catch (err) {
    log.warn("openShare failed", err);
    return { ok: false, error: "Could not reach Unduhin" };
  }
}
