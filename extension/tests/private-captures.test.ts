// The pure half of the private-capture memory: which app rows came from a
// private window, so the app's later requests about them stay in the
// private session, and which window a private hand-back opens in.

import { describe, expect, it } from "vitest";

import {
  isPrivateCapture,
  NO_PRIVATE_CAPTURES,
  parsePrivateCaptures,
  pickPrivateWindow,
  withRowSession,
} from "../src/background/private-captures.js";

const sentPrivately = (urls: string[]) => ({ incognito: true, id: null, urls });

describe("withRowSession: a private capture", () => {
  it("is remembered by URL until the app names its row", () => {
    const next = withRowSession(
      NO_PRIVATE_CAPTURES,
      sentPrivately(["https://cdn.test/a.zip", "https://site.test/get?a"]),
    );
    expect(next).toEqual({ ids: [], urls: ["https://cdn.test/a.zip", "https://site.test/get?a"] });
  });

  it("is remembered by row id once acked, and its URLs are dropped", () => {
    const sent = withRowSession(NO_PRIVATE_CAPTURES, sentPrivately(["https://cdn.test/a.zip"]));
    const acked = withRowSession(sent, { incognito: true, id: 12, urls: ["https://cdn.test/a.zip"] });
    expect(acked).toEqual({ ids: [12], urls: [] });
  });

  it("keeps its URLs when the ack names no row (ask-first is acked with id 0)", () => {
    const sent = withRowSession(NO_PRIVATE_CAPTURES, sentPrivately(["https://cdn.test/a.zip"]));
    const acked = withRowSession(sent, { incognito: true, id: 0, urls: ["https://cdn.test/a.zip"] });
    expect(acked).toEqual(sent);
  });

  it("drops the fragment, which never reaches the app", () => {
    const next = withRowSession(NO_PRIVATE_CAPTURES, sentPrivately(["https://host.test/id#file.rar"]));
    expect(next.urls).toEqual(["https://host.test/id"]);
  });

  it("skips empty URLs", () => {
    expect(withRowSession(NO_PRIVATE_CAPTURES, sentPrivately(["", "#x"]))).toEqual(
      NO_PRIVATE_CAPTURES,
    );
  });

  it("moves a repeat to the front without a duplicate", () => {
    let state = withRowSession(NO_PRIVATE_CAPTURES, { incognito: true, id: 1, urls: [] });
    state = withRowSession(state, { incognito: true, id: 2, urls: [] });
    state = withRowSession(state, { incognito: true, id: 1, urls: [] });
    expect(state.ids).toEqual([1, 2]);
  });

  it("keeps only the newest entries", () => {
    let state = NO_PRIVATE_CAPTURES;
    for (let id = 1; id <= 5; id++) {
      state = withRowSession(state, { incognito: true, id, urls: [] }, 3);
      state = withRowSession(state, sentPrivately([`https://a.test/${id}`]), 3);
    }
    expect(state.ids).toEqual([5, 4, 3]);
    expect(state.urls).toEqual(["https://a.test/5", "https://a.test/4", "https://a.test/3"]);
  });
});

describe("withRowSession: a regular capture", () => {
  const privately = withRowSession(
    withRowSession(NO_PRIVATE_CAPTURES, { incognito: true, id: 7, urls: [] }),
    sentPrivately(["https://cdn.test/file.zip"]),
  );

  it("forgets a URL first downloaded privately", () => {
    // The same file, now from a regular window: the newer capture wins.
    const next = withRowSession(privately, {
      incognito: false,
      id: null,
      urls: ["https://cdn.test/file.zip"],
    });
    expect(next).toEqual({ ids: [7], urls: [] });
  });

  it("forgets its row id, in case the app reused a deleted private row's id", () => {
    const next = withRowSession(privately, { incognito: false, id: 7, urls: [] });
    expect(next.ids).toEqual([]);
  });

  it("never adds anything", () => {
    expect(
      withRowSession(NO_PRIVATE_CAPTURES, { incognito: false, id: 3, urls: ["https://a.test/x"] }),
    ).toEqual(NO_PRIVATE_CAPTURES);
  });
});

describe("withRowSession: purity", () => {
  it("returns a new object and leaves the input alone", () => {
    const before = withRowSession(NO_PRIVATE_CAPTURES, { incognito: true, id: 1, urls: [] });
    const after = withRowSession(before, { incognito: true, id: 2, urls: [] });
    expect(before.ids).toEqual([1]);
    expect(after).not.toBe(before);
  });
});

describe("isPrivateCapture", () => {
  const state = withRowSession(
    withRowSession(NO_PRIVATE_CAPTURES, { incognito: true, id: 7, urls: [] }),
    sentPrivately(["https://cdn.test/file.zip"]),
  );

  it("matches the row id", () => {
    expect(isPrivateCapture(state, 7, "https://other.test/x")).toBe(true);
  });

  it("matches the URL, ignoring a fragment", () => {
    // A row the app created from an ask-first dialog has an id we never saw.
    expect(isPrivateCapture(state, 99, "https://cdn.test/file.zip#name")).toBe(true);
  });

  it("does not match a regular row", () => {
    expect(isPrivateCapture(state, 8, "https://cdn.test/other.zip")).toBe(false);
  });

  it("does not match on a missing id or URL", () => {
    expect(isPrivateCapture(state, null, null)).toBe(false);
    expect(isPrivateCapture(NO_PRIVATE_CAPTURES, 7, "https://cdn.test/file.zip")).toBe(false);
  });
});

describe("parsePrivateCaptures", () => {
  it("reads back what was stored", () => {
    const state = withRowSession(NO_PRIVATE_CAPTURES, { incognito: true, id: 3, urls: [] });
    expect(parsePrivateCaptures(JSON.parse(JSON.stringify(state)))).toEqual(state);
  });

  it("treats anything malformed as empty", () => {
    expect(parsePrivateCaptures(undefined)).toEqual(NO_PRIVATE_CAPTURES);
    expect(parsePrivateCaptures("nope")).toEqual(NO_PRIVATE_CAPTURES);
    expect(parsePrivateCaptures({ ids: "1", urls: 2 })).toEqual(NO_PRIVATE_CAPTURES);
  });

  it("keeps only well-typed entries", () => {
    expect(
      parsePrivateCaptures({ ids: [1, "2", -3, 4.5, 6], urls: ["https://a.test", 5, ""] }),
    ).toEqual({ ids: [1, 6], urls: ["https://a.test"] });
  });
});

describe("pickPrivateWindow", () => {
  it("picks the focused private window", () => {
    const windows = [
      { id: 1, incognito: true, focused: false },
      { id: 2, incognito: false, focused: false },
      { id: 3, incognito: true, focused: true },
    ];
    expect(pickPrivateWindow(windows)).toBe(3);
  });

  it("picks the last private window when none is focused", () => {
    const windows = [
      { id: 1, incognito: true, focused: false },
      { id: 4, incognito: true, focused: false },
      { id: 2, incognito: false, focused: true },
    ];
    expect(pickPrivateWindow(windows)).toBe(4);
  });

  it("never picks a regular window", () => {
    expect(pickPrivateWindow([{ id: 2, incognito: false, focused: true }])).toBeNull();
  });

  it("skips a window with no id", () => {
    expect(pickPrivateWindow([{ incognito: true, focused: true }])).toBeNull();
  });
});
