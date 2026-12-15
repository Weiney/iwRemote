/**
 * Zero-dependency Chinese Pinyin initials + substring/acronym matcher for Snug App Library search.
 */

const PINYIN_ANCHORS: ReadonlyArray<readonly [string, string]> = [
  ["a", "阿"],
  ["b", "八"],
  ["c", "擦"],
  ["d", "搭"],
  ["e", "蛾"],
  ["f", "发"],
  ["g", "旮"],
  ["h", "哈"],
  ["j", "讥"],
  ["k", "咔"],
  ["l", "垃"],
  ["m", "妈"],
  ["n", "拿"],
  ["o", "哦"],
  ["p", "啪"],
  ["q", "七"],
  ["r", "然"],
  ["s", "撒"],
  ["t", "他"],
  ["w", "挖"],
  ["x", "夕"],
  ["y", "压"],
  ["z", "匝"],
];

/** Common polyphone & high-frequency app-title overrides (multiple initials allowed). */
const POLYPHONE_MAP: Record<string, string> = {
  乐: "ly",
  重: "cz",
  长: "cz",
  行: "xh",
  调: "td",
  传: "cz",
  查: "cz",
  数: "s",
  解: "jx",
  校: "xj",
  藏: "cz",
  单: "ds",
  便: "bp",
  好: "h",
  省: "sx",
  度: "d",
  和: "h",
  为: "w",
  发: "f",
  得: "d",
  看: "k",
  干: "g",
  还: "h",
  说: "s",
  会: "hk",
  卡: "kq",
  秘: "mb",
  奇: "qj",
  刷: "s",
  绿: "l",
  率: "ls",
  弹: "td",
  落: "l",
  模: "m",
  区: "q",
};

const FALLBACK_CHAR_MAP: Record<string, string> = {
  微: "w",
  信: "x",
  飞: "f",
  书: "s",
  钉: "d",
  浏: "l",
  览: "l",
  器: "q",
  终: "z",
  端: "d",
  文: "w",
  件: "j",
  资: "z",
  源: "y",
  管: "g",
  理: "l",
  记: "j",
  事: "s",
  本: "b",
  任: "r",
  务: "w",
  系: "x",
  统: "t",
  设: "s",
  置: "z",
  控: "k",
  制: "z",
  台: "t",
  桌: "z",
  面: "m",
  屏: "p",
  幕: "m",
  截: "j",
  图: "t",
  音: "y",
  频: "p",
  视: "s",
  聊: "l",
  天: "t",
  议: "y",
  腾: "t",
  讯: "x",
  支: "z",
  付: "f",
  宝: "b",
  淘: "t",
  网: "w",
  盘: "p",
  歌: "g",
  曲: "q",
  编: "b",
  辑: "j",
  译: "y",
  码: "m",
  工: "g",
  作: "z",
  具: "j",
  搜: "s",
  索: "s",
  邮: "y",
  日: "r",
  历: "l",
  时: "s",
  钟: "z",
  计: "j",
  算: "s",
  画: "h",
  录: "l",
  输: "s",
  隐: "y",
  私: "s",
  虚: "x",
  拟: "n",
  应: "y",
  用: "y",
  程: "c",
  序: "x",
  快: "k",
  捷: "j",
  命: "m",
  令: "l",
  提: "t",
  示: "s",
  符: "f",
  电: "d",
  脑: "n",
  此: "c",
  相: "x",
  册: "c",
  机: "j",
  云: "y",
  易: "y",
  哔: "b",
  哩: "l",
  剪: "j",
  映: "y",
  谷: "g",
};

let cachedCollator: Intl.Collator | null | undefined;

function getZhCollator(): Intl.Collator | null {
  if (cachedCollator !== undefined) return cachedCollator;
  try {
    const col = new Intl.Collator("zh-Hans-CN", { sensitivity: "base" });
    // Verify the runtime actually orders Chinese by Pinyin (e.g. "啊" < "波" < "擦").
    if (col.compare("啊", "波") < 0 && col.compare("波", "擦") < 0) {
      cachedCollator = col;
    } else {
      cachedCollator = null;
    }
  } catch {
    cachedCollator = null;
  }
  return cachedCollator;
}

function isHanzi(ch: string): boolean {
  const code = ch.charCodeAt(0);
  return code >= 0x4e00 && code <= 0x9fff;
}

/** Returns all acceptable Pinyin initials for a single character (1+ chars for polyphones). */
function getCharInitialOptions(ch: string): string {
  const poly = POLYPHONE_MAP[ch];
  if (poly) return poly;
  const fallback = FALLBACK_CHAR_MAP[ch];
  const col = getZhCollator();
  if (col && isHanzi(ch)) {
    let matched = "";
    for (const [initial, anchor] of PINYIN_ANCHORS) {
      if (col.compare(ch, anchor) >= 0) {
        matched = initial;
      }
    }
    if (matched) return matched;
  }
  if (fallback) return fallback;
  return "";
}

/**
 * Extracts canonical Pinyin initials for Chinese characters, plus ASCII letters/digits.
 * Example: `"文件资源管理器"` -> `"wjzyglq"`.
 */
export function getPinyinInitials(text: string): string {
  let out = "";
  for (const ch of text) {
    if (isHanzi(ch)) {
      const opts = getCharInitialOptions(ch);
      if (opts) out += opts[0];
    } else if (/^[a-zA-Z0-9]$/.test(ch)) {
      out += ch.toLowerCase();
    }
  }
  return out;
}

/** Extracts per-character initial candidate sets for matching polyphones & mixed strings. */
function getInitialOptionsList(text: string): string[] {
  const list: string[] = [];
  for (const ch of text) {
    if (isHanzi(ch)) {
      const opts = getCharInitialOptions(ch);
      if (opts) list.push(opts);
    } else if (/^[a-zA-Z0-9]$/.test(ch)) {
      list.push(ch.toLowerCase());
    }
  }
  return list;
}

/** Extracts English word/CamelCase initials (e.g. `"Visual Studio Code"` -> `"vsc"`). */
function getWordAcronym(text: string): string {
  const parts = text
    .replace(/([a-z0-9])([A-Z])/g, "$1 $2")
    .split(/[^a-zA-Z0-9]+/)
    .filter(Boolean);
  return parts.map((p) => p[0]!.toLowerCase()).join("");
}

function matchesContiguousOptions(slots: readonly string[], query: string): boolean {
  if (query.length === 0) return true;
  if (query.length > slots.length) return false;
  for (let start = 0; start <= slots.length - query.length; start++) {
    let ok = true;
    for (let i = 0; i < query.length; i++) {
      if (!slots[start + i]!.includes(query[i]!)) {
        ok = false;
        break;
      }
    }
    if (ok) return true;
  }
  return false;
}

function matchesSubsequenceOptions(slots: readonly string[], query: string): boolean {
  if (query.length === 0) return true;
  let qi = 0;
  for (let si = 0; si < slots.length && qi < query.length; si++) {
    if (slots[si]!.includes(query[qi]!)) {
      qi++;
    }
  }
  return qi === query.length;
}

/**
 * Matches a search query against one or more candidate strings using:
 * 1. Case-insensitive substring match
 * 2. Chinese Pinyin initials (contiguous or subsequence for multi-char queries)
 * 3. English word/CamelCase acronyms (e.g. `"vsc"` -> `"Visual Studio Code"`)
 */
export function matchesAppQuery(query: string, ...fields: Array<string | undefined | null>): boolean {
  const q = query.trim().toLowerCase();
  if (!q) return true;
  const compactQ = q.replace(/\s+/g, "");
  const isAsciiQuery = /^[a-z0-9]+$/.test(compactQ);

  for (const raw of fields) {
    if (!raw) continue;
    const lower = raw.toLowerCase();
    if (lower.includes(q)) return true;

    if (isAsciiQuery) {
      const slots = getInitialOptionsList(raw);
      if (matchesContiguousOptions(slots, compactQ)) return true;
      if (compactQ.length >= 2 && matchesSubsequenceOptions(slots, compactQ)) return true;
      const acronym = getWordAcronym(raw);
      if (acronym && acronym.includes(compactQ)) return true;
    }
  }
  return false;
}
