// The TeraBox lookup, against a fake of the two pages it talks to. Shapes
// (string and number `isdir`, the regional redirect, guests getting files
// without `dlink`) are copied from live answers.

import { describe, expect, it } from "vitest";

import {
  listShare,
  parseJsToken,
  shareDomainOf,
  shareIdOf,
  type ShareDeps,
} from "../src/background/share-resolver.js";

const LINK = "https://www.terabox.app/sharing/link?surl=SBZ_hily";
const PAGE = "<script>try { eval(decodeURIComponent(`fn%28%22AB12%22%29`)) }</script>";

type Items = Record<string, unknown>[];

function fakeResponse(url: string, body: string): Response {
  const res = new Response(body, { status: 200 });
  Object.defineProperty(res, "url", { value: url });
  return res;
}

function fakeDeps(
  folders: Record<string, Items | number>,
  opts: { login?: string; host?: string } = {},
): ShareDeps & { readonly requests: URL[] } {
  const requests: URL[] = [];
  return {
    requests,
    hasLogin: async (d) => d === (opts.login ?? "terabox.app"),
    fetch: async (raw) => {
      const url = new URL(raw);
      requests.push(url);
      if (url.pathname === "/sharing/link") {
        return fakeResponse(`https://${opts.host ?? "dm.terabox.app"}/sharing/link`, PAGE);
      }
      const answer = folders[url.searchParams.get("dir") ?? ""] ?? 2;
      const page = Number(url.searchParams.get("page"));
      return fakeResponse(
        raw,
        JSON.stringify(
          typeof answer === "number"
            ? { errno: answer }
            : { errno: 0, list: answer.slice((page - 1) * 100, page * 100) },
        ),
      );
    },
  };
}

const file = (id: number, name: string, dlink?: string) => ({
  fs_id: id,
  isdir: 0,
  server_filename: name,
  size: 10,
  ...(dlink === undefined ? {} : { dlink }),
});
const folder = (path: string) => ({
  fs_id: "1",
  isdir: "1",
  path,
  server_filename: path.split("/").pop(),
  size: "0",
});

describe("share links", () => {
  it("reads the id from both link shapes", () => {
    expect(shareIdOf(LINK)).toBe("SBZ_hily");
    expect(shareIdOf("https://1024terabox.com/s/1SBZ_hily")).toBe("SBZ_hily");
  });

  it("rejects look-alike hosts and plain http", () => {
    expect(shareDomainOf("https://evil-terabox.com/s/1a")).toBeNull();
    expect(shareDomainOf("https://terabox.com.evil.example/s/1a")).toBeNull();
    expect(shareDomainOf("http://terabox.com/s/1a")).toBeNull();
    expect(shareDomainOf("https://terabox.com:8443/s/1a")).toBeNull();
  });

  it("finds the page token", () => {
    expect(parseJsToken(PAGE)).toBe("AB12");
    expect(parseJsToken("<html></html>")).toBeNull();
  });
});

describe("listShare", () => {
  it("walks subfolders on the host the page redirected to", async () => {
    const deps = fakeDeps({
      "": [folder("/x/album")],
      "/x/album": [folder("/x/album/cd"), file(7, "a.rar", "https://dm-d.terabox.app/file/a")],
      "/x/album/cd": [file(8, "b.rar", "https://dm-d.terabox.app/file/b")],
    });
    const out = await listShare(LINK, null, deps);
    expect(out).toEqual({
      ok: true,
      entries: [
        {
          id: "7",
          path: "album/a.rar",
          size: 10,
          url: "https://dm-d.terabox.app/file/a",
          pageUrl: "https://dm.terabox.app/sharing/link?surl=SBZ_hily&path=%2Fx%2Falbum",
        },
        {
          id: "8",
          path: "album/cd/b.rar",
          size: 10,
          url: "https://dm-d.terabox.app/file/b",
          pageUrl: "https://dm.terabox.app/sharing/link?surl=SBZ_hily&path=%2Fx%2Falbum%2Fcd",
        },
      ],
    });
    expect(deps.requests.slice(1).every((u) => u.host === "dm.terabox.app")).toBe(true);
  });

  it("reads every page of a long folder", async () => {
    const many = Array.from({ length: 150 }, (_, i) => file(i, `${i}.bin`, "https://d/x"));
    const out = await listShare(LINK, null, fakeDeps({ "": many }));
    expect(out.ok && out.entries.length).toBe(150);
  });

  it("looks a single file up in its own folder only", async () => {
    const deps = fakeDeps({
      "/x": [folder("/x/cd"), file(7, "a", "https://d/a"), file(8, "b", "https://d/b")],
    });
    const out = await listShare(`${LINK}&path=%2Fx`, "8", deps);
    expect(out.ok && out.entries.map((e) => e.id)).toEqual(["8"]);
    expect(deps.requests).toHaveLength(2);
  });

  it("uses the domain the browser is logged in to", async () => {
    const deps = fakeDeps(
      { "": [file(1, "a", "https://d/a")] },
      { login: "1024terabox.com", host: "www.1024terabox.com" },
    );
    await listShare(LINK, null, deps);
    expect(deps.requests[0]!.host).toBe("www.1024terabox.com");
  });

  it("asks for a login when no file has a link", async () => {
    const out = await listShare(LINK, null, fakeDeps({ "": [file(1, "a")] }));
    expect(out).toEqual({ ok: false, error: "loginRequired" });
  });

  it.each([
    [-9, "passwordRequired"],
    [105, "notFound"],
    [400210, "failed"],
  ])("maps errno %i to %s", async (errno, error) => {
    expect(await listShare(LINK, null, fakeDeps({ "": errno }))).toEqual({ ok: false, error });
  });

  it("stops at a share that is too large", async () => {
    const many = Array.from({ length: 1200 }, (_, i) => file(i, `${i}`, "https://d/x"));
    const out = await listShare(LINK, null, fakeDeps({ "": many }));
    expect(out).toEqual({ ok: false, error: "tooManyFiles" });
  });

  it("refuses a redirect off TeraBox", async () => {
    const out = await listShare(LINK, null, fakeDeps({}, { host: "evil.example" }));
    expect(out).toEqual({ ok: false, error: "failed" });
  });
});
