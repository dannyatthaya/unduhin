// The pure half of the cookie-store choice. A lookup must read the store of
// the session the download belongs to: a tab's own store when the tab is
// known, the private session's store for a private-window download, and
// NOTHING when a private download's store cannot be found — the regular
// profile's cookies must never stand in for a private session's.

import { describe, expect, it } from "vitest";

import { chooseCookieStore, storeIdForTab } from "../src/background/cookie-forwarder.js";

const stores = [
  { id: "0", tabIds: [1, 2, 3] }, // regular profile
  { id: "1", tabIds: [7, 9] }, // incognito
];
const privateTabs = new Set([7, 9]);
const noPrivateTabs = new Set<number>();

describe("storeIdForTab", () => {
  it("finds the incognito store for an incognito tab", () => {
    expect(storeIdForTab(stores, 9)).toBe("1");
  });

  it("finds the regular store for a regular tab", () => {
    expect(storeIdForTab(stores, 2)).toBe("0");
  });

  it("returns undefined for a tab no store lists", () => {
    expect(storeIdForTab(stores, 42)).toBeUndefined();
  });
});

describe("chooseCookieStore", () => {
  it("reads the default store when nothing identifies the session", () => {
    expect(chooseCookieStore(stores, privateTabs, {})).toEqual({ kind: "default" });
  });

  it("reads a known tab's own store", () => {
    expect(chooseCookieStore(stores, privateTabs, { tabId: 9 })).toEqual({
      kind: "store",
      storeId: "1",
    });
    expect(chooseCookieStore(stores, privateTabs, { tabId: 2 })).toEqual({
      kind: "store",
      storeId: "0",
    });
  });

  it("keeps the default store for a regular tab no store lists", () => {
    expect(chooseCookieStore(stores, privateTabs, { tabId: 42 })).toEqual({ kind: "default" });
  });

  it("reads the private store for a private download with no tab", () => {
    // A `chrome.downloads` item names no tab, only that it is incognito.
    expect(chooseCookieStore(stores, privateTabs, { incognito: true })).toEqual({
      kind: "store",
      storeId: "1",
    });
  });

  it("falls back to the private store when a private tab is not listed", () => {
    expect(chooseCookieStore(stores, privateTabs, { tabId: 42, incognito: true })).toEqual({
      kind: "store",
      storeId: "1",
    });
  });

  it("sends no cookies for a private download whose store is gone", () => {
    // Every private window closed: the private store is no longer listed.
    // Reading the default store here would leak the regular session.
    const regularOnly = [{ id: "0", tabIds: [1, 2, 3] }];
    expect(chooseCookieStore(regularOnly, noPrivateTabs, { incognito: true })).toEqual({
      kind: "none",
    });
  });

  it("never picks the regular store for a private download", () => {
    // The private tab ids say which store is private, whatever its id.
    const renumbered = [
      { id: "private", tabIds: [4] },
      { id: "regular", tabIds: [5] },
    ];
    expect(chooseCookieStore(renumbered, new Set([4]), { incognito: true })).toEqual({
      kind: "store",
      storeId: "private",
    });
  });

  it("ignores a negative tab id (no tab)", () => {
    expect(chooseCookieStore(stores, privateTabs, { tabId: -1 })).toEqual({ kind: "default" });
  });
});
