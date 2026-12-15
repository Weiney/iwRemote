export interface TerminalModifierLatches {
  readonly ctrl: boolean;
  readonly alt: boolean;
}

export type QuickKeySpec =
  | { readonly id: string; readonly label: string; readonly kind: "seq"; readonly seq: string; readonly chord?: boolean }
  | { readonly id: "ctrl" | "alt"; readonly label: string; readonly kind: "latch" }
  | { readonly id: "paste"; readonly labelKey: string; readonly kind: "paste" };

export const TERMINAL_QUICK_KEYS: readonly QuickKeySpec[] = [
  { id: "esc", label: "Esc", kind: "seq", seq: "\x1b" },
  { id: "tab", label: "Tab", kind: "seq", seq: "\t" },
  { id: "ctrl", label: "Ctrl", kind: "latch" },
  { id: "alt", label: "Alt", kind: "latch" },
  { id: "up", label: "↑", kind: "seq", seq: "\x1b[A" },
  { id: "down", label: "↓", kind: "seq", seq: "\x1b[B" },
  { id: "left", label: "←", kind: "seq", seq: "\x1b[D" },
  { id: "right", label: "→", kind: "seq", seq: "\x1b[C" },
  { id: "ctrl-c", label: "^C", kind: "seq", seq: "\x03", chord: true },
  { id: "ctrl-d", label: "^D", kind: "seq", seq: "\x04", chord: true },
  { id: "ctrl-z", label: "^Z", kind: "seq", seq: "\x1a", chord: true },
  { id: "ctrl-l", label: "^L", kind: "seq", seq: "\x0c", chord: true },
  { id: "dash", label: "-", kind: "seq", seq: "-" },
  { id: "slash", label: "/", kind: "seq", seq: "/" },
  { id: "tilde", label: "~", kind: "seq", seq: "~" },
  { id: "pipe", label: "|", kind: "seq", seq: "|" },
  { id: "paste", labelKey: "viewer.terminal.paste", kind: "paste" },
] as const;

export function toCtrlChar(ch: string): string | null {
  if (ch.length !== 1) return null;
  const code = ch.charCodeAt(0);
  if (code >= 0x61 && code <= 0x7a) {
    return String.fromCharCode(code - 0x60);
  }
  if (code >= 0x41 && code <= 0x5a) {
    return String.fromCharCode(code - 0x40);
  }
  switch (ch) {
    case "@":
    case " ":
      return "\x00";
    case "[":
      return "\x1b";
    case "\\":
      return "\x1c";
    case "]":
      return "\x1d";
    case "^":
      return "\x1e";
    case "_":
      return "\x1f";
    case "?":
      return "\x7f";
    default:
      return null;
  }
}

export function applyTerminalLatches(
  data: string,
  latches: TerminalModifierLatches,
): { readonly out: string; readonly consumed: boolean } {
  if (!data || (!latches.ctrl && !latches.alt)) {
    return { out: data, consumed: false };
  }
  let transformed = data;
  if (latches.ctrl && data.length === 1) {
    const ctrlSeq = toCtrlChar(data);
    if (ctrlSeq !== null) {
      transformed = ctrlSeq;
    }
  }
  if (latches.alt) {
    transformed = `\x1b${transformed}`;
  }
  return { out: transformed, consumed: true };
}

export function formatShellTabLabel(shellPath: string | null | undefined, index: number): string {
  const raw = (shellPath ?? "").trim();
  if (!raw) return `shell #${index}`;
  const leaf = raw.split(/[\\/]/).pop() ?? raw;
  const clean = leaf.replace(/\.exe$/i, "").trim() || "shell";
  return `${clean} #${index}`;
}
