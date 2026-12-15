import { describe, expect, it } from "vitest";
import { getPinyinInitials, matchesAppQuery } from "../../src/viewer/pinyinMatch";

describe("pinyinMatch", () => {
  it("extracts Chinese Pinyin initials accurately for common app titles", () => {
    expect(getPinyinInitials("微信")).toBe("wx");
    expect(getPinyinInitials("飞书")).toBe("fs");
    expect(getPinyinInitials("钉钉")).toBe("dd");
    expect(getPinyinInitials("浏览器")).toBe("llq");
    expect(getPinyinInitials("终端")).toBe("zd");
    expect(getPinyinInitials("文件资源管理器")).toBe("wjzyglq");
    expect(getPinyinInitials("记事本")).toBe("jsb");
    expect(getPinyinInitials("任务管理器")).toBe("rwglq");
    expect(getPinyinInitials("系统设置")).toBe("xtsz");
  });

  it("matches Chinese app names by Pinyin initials, polyphones, substrings, and English acronyms", () => {
    expect(matchesAppQuery("wx", "微信")).toBe(true);
    expect(matchesAppQuery("WX", "微信")).toBe(true);
    expect(matchesAppQuery("fs", "飞书")).toBe(true);
    expect(matchesAppQuery("dd", "钉钉")).toBe(true);
    expect(matchesAppQuery("llq", "Microsoft Edge 浏览器")).toBe(true);
    expect(matchesAppQuery("zd", "终端")).toBe(true);
    expect(matchesAppQuery("wj", "文件资源管理器")).toBe(true);
    expect(matchesAppQuery("zyglq", "文件资源管理器")).toBe(true);
    expect(matchesAppQuery("jsb", "记事本")).toBe(true);
    expect(matchesAppQuery("rwglq", "任务管理器")).toBe(true);
    expect(matchesAppQuery("sz", "系统设置")).toBe(true);

    // Polyphone support
    expect(matchesAppQuery("yy", "网易云音乐")).toBe(true);
    expect(matchesAppQuery("yl", "网易云音乐")).toBe(true);
    expect(matchesAppQuery("cq", "重庆")).toBe(true);

    // Substring & English acronym
    expect(matchesAppQuery("vsc", "Visual Studio Code")).toBe(true);
    expect(matchesAppQuery("edge", "Microsoft Edge")).toBe(true);

    // Non-matching query
    expect(matchesAppQuery("xyz", "微信", "WeChat")).toBe(false);
  });
});
