import { describe, expect, it } from "vitest";

import { classifyLink } from "@/lib/linkInput";
import { isShareLink } from "@/lib/shareLink";

describe("isShareLink", () => {
  it.each([
    "https://www.terabox.app/sharing/link?surl=SBZHily7fx",
    "https://1024terabox.com/s/1SBZHily7fx",
    "  https://dm.terabox.app/sharing/link?surl=SBZHily7fx&clearCache=1 ",
  ])("accepts %s", (link) => {
    expect(isShareLink(link)).toBe(true);
    expect(classifyLink(link)).toBe("share");
  });

  it.each([
    "https://evil-terabox.com/s/1abc",
    "https://terabox.com.evil.example/s/1abc",
    "http://terabox.com/s/1abc",
    "https://terabox.com:8443/s/1abc",
    "https://www.terabox.com/main?category=all",
    "https://dm-d.terabox.app/file/ab?fid=1-2-3",
    "not a link",
  ])("rejects %s", (link) => {
    expect(isShareLink(link)).toBe(false);
  });
});
