import { describe, expect, it } from "vitest";
import { breadcrumbs, joinRemotePath } from "../../src/viewer/files/paths";
import { formatBitrate, formatBytes } from "../../src/viewer/format";

describe("remote paths", () => {
  it("joins Windows and POSIX paths", () => {
    expect(joinRemotePath("", "C:\\", "\\")).toBe("C:\\");
    expect(joinRemotePath("", "D:", "\\")).toBe("D:\\");
    expect(joinRemotePath("C:\\", "Users", "\\")).toBe("C:\\Users");
    expect(joinRemotePath("C:\\Users", "bob", "\\")).toBe("C:\\Users\\bob");
    expect(joinRemotePath("/", "home", "/")).toBe("/home");
    expect(joinRemotePath("/home", "bob", "/")).toBe("/home/bob");
  });

  it("builds breadcrumbs with a root crumb", () => {
    expect(breadcrumbs("C:\\Users\\bob", "\\")).toEqual([
      { label: "", path: "" },
      { label: "C:", path: "C:\\" },
      { label: "Users", path: "C:\\Users" },
      { label: "bob", path: "C:\\Users\\bob" },
    ]);
    expect(breadcrumbs("", "\\")).toEqual([{ label: "", path: "" }]);
    expect(breadcrumbs("/home/bob", "/")).toEqual([
      { label: "/", path: "/" },
      { label: "home", path: "/home" },
      { label: "bob", path: "/home/bob" },
    ]);
  });

  it("clamps breadcrumbs to sandbox rootPath when provided", () => {
    const root = "C:\\Users\\alice\\Downloads\\iwRemote";
    expect(breadcrumbs(root, "\\", root)).toEqual([{ label: "iwRemote", path: root }]);
    expect(breadcrumbs(`${root}\\sub\\nested`, "\\", root)).toEqual([
      { label: "iwRemote", path: root },
      { label: "sub", path: `${root}\\sub` },
      { label: "nested", path: `${root}\\sub\\nested` },
    ]);
    // Case-insensitive Windows drive match
    expect(breadcrumbs("c:\\users\\alice\\downloads\\iwremote\\docs", "\\", root)).toEqual([
      { label: "iwRemote", path: root },
      { label: "docs", path: `${root}\\docs` },
    ]);
  });
});

describe("format", () => {
  it("formats bitrate and bytes", () => {
    expect(formatBitrate(8200)).toBe("8.2 Mbps");
    expect(formatBitrate(850)).toBe("850 kbps");
    expect(formatBitrate(null)).toBe("–");
    expect(formatBytes(512)).toBe("512 B");
    expect(formatBytes(1536)).toBe("1.5 KB");
    expect(formatBytes(5 * 1024 * 1024)).toBe("5.0 MB");
  });
});
