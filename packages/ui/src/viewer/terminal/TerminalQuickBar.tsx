import { Check, ChevronDown, ClipboardPaste, Copy, Keyboard } from "lucide-react";
import { useT } from "../../shared/i18n";
import { TERMINAL_QUICK_KEYS, type TerminalModifierLatches } from "./quickKeys";

export interface TerminalQuickBarProps {
  readonly latches: TerminalModifierLatches;
  readonly ariaLabel: string;
  readonly disabled?: boolean;
  readonly copyDisabled?: boolean;
  readonly hasSelection?: boolean;
  readonly copied?: boolean;
  readonly showKeyboardToggle?: boolean;
  readonly keyboardDismissed?: boolean;
  readonly onToggleLatch: (mod: "ctrl" | "alt") => void;
  readonly onSendSequence: (seq: string) => void;
  readonly onPasteClipboard: () => void;
  readonly onCopyAction: () => void;
  readonly onDismissKeyboard?: () => void;
  readonly onShowKeyboard?: () => void;
}

export function TerminalQuickBar({
  latches,
  ariaLabel,
  disabled = false,
  copyDisabled = false,
  hasSelection = false,
  copied = false,
  showKeyboardToggle = false,
  keyboardDismissed = false,
  onToggleLatch,
  onSendSequence,
  onPasteClipboard,
  onCopyAction,
  onDismissKeyboard,
  onShowKeyboard,
}: TerminalQuickBarProps) {
  const t = useT();

  const keepTerminalFocus = (e: React.SyntheticEvent) => {
    e.preventDefault();
  };

  return (
    <div
      className="iwr-term-quickbar"
      data-testid="terminal-quick-bar"
      role="toolbar"
      aria-label={ariaLabel}
    >
      <div className="iwr-term-quickbar__scroll">
        {TERMINAL_QUICK_KEYS.map((item) => {
          if (item.kind === "latch") {
            const active = item.id === "ctrl" ? latches.ctrl : latches.alt;
            return (
              <button
                key={item.id}
                type="button"
                className={
                  active
                    ? "iwr-term-key iwr-term-key--latch iwr-term-key--active"
                    : "iwr-term-key iwr-term-key--latch"
                }
                aria-pressed={active}
                disabled={disabled}
                onMouseDown={keepTerminalFocus}
                onClick={() => onToggleLatch(item.id)}
              >
                {item.label}
              </button>
            );
          }
          if (item.kind === "paste") {
            const label = t(item.labelKey);
            return (
              <span key={item.id} className="iwr-term-quickbar__clipboard-group">
                <button
                  type="button"
                  className={
                    copied
                      ? "iwr-term-key iwr-term-key--copy iwr-term-key--copied"
                      : hasSelection
                        ? "iwr-term-key iwr-term-key--copy iwr-term-key--active"
                        : "iwr-term-key iwr-term-key--copy"
                  }
                  data-testid="terminal-quick-copy-btn"
                  aria-label={t("viewer.terminal.copy")}
                  disabled={copyDisabled}
                  onMouseDown={keepTerminalFocus}
                  onClick={onCopyAction}
                >
                  {copied ? (
                    <Check size={13} aria-hidden="true" />
                  ) : (
                    <Copy size={13} aria-hidden="true" />
                  )}
                  <span>{copied ? t("viewer.terminal.copied") : t("viewer.terminal.copy")}</span>
                </button>
                <button
                  type="button"
                  className="iwr-term-key iwr-term-key--paste"
                  disabled={disabled}
                  onMouseDown={keepTerminalFocus}
                  onClick={onPasteClipboard}
                >
                  <ClipboardPaste size={13} aria-hidden="true" />
                  <span>{label}</span>
                </button>
              </span>
            );
          }
          return (
            <button
              key={item.id}
              type="button"
              className={item.chord ? "iwr-term-key iwr-term-key--chord" : "iwr-term-key"}
              disabled={disabled}
              onMouseDown={keepTerminalFocus}
              onClick={() => onSendSequence(item.seq)}
            >
              {item.label}
            </button>
          );
        })}
      </div>
      {showKeyboardToggle ? (
        <div className="iwr-term-quickbar__kb-wrap">
          <button
            type="button"
            className={
              keyboardDismissed
                ? "iwr-term-key iwr-term-quickbar__kb-btn iwr-term-quickbar__kb-btn--show"
                : "iwr-term-key iwr-term-quickbar__kb-btn"
            }
            data-testid="terminal-keyboard-toggle-btn"
            aria-label={
              keyboardDismissed
                ? t("viewer.terminal.showKeyboard")
                : t("viewer.terminal.hideKeyboard")
            }
            title={
              keyboardDismissed
                ? t("viewer.terminal.showKeyboard")
                : t("viewer.terminal.hideKeyboard")
            }
            onClick={keyboardDismissed ? onShowKeyboard : onDismissKeyboard}
          >
            {keyboardDismissed ? (
              <>
                <Keyboard size={14} aria-hidden="true" />
                <span>{t("viewer.terminal.keyboardShort")}</span>
              </>
            ) : (
              <>
                <ChevronDown size={14} aria-hidden="true" />
                <span>{t("viewer.terminal.hideKeyboardShort")}</span>
              </>
            )}
          </button>
        </div>
      ) : null}
    </div>
  );
}
