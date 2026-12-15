import { createContext, useContext, useEffect, useId, useLayoutEffect, useMemo, useRef, useState, type ReactNode, type RefObject } from "react";
import { createPortal } from "react-dom";
import { Check, ChevronDown, X } from "lucide-react";
import { encodeQr } from "@iwr/protocol";
import { BlinkyScene } from "./BrandMascot";
import { useT } from "./i18n";

function isInstantExitEnvironment(): boolean {
  return typeof navigator !== "undefined" && /jsdom/i.test(navigator.userAgent);
}

function prefersReducedMotion(): boolean {
  return (
    typeof window !== "undefined" &&
    typeof window.matchMedia === "function" &&
    window.matchMedia("(prefers-reduced-motion: reduce)").matches
  );
}

/**
 * Keeps an element mounted during its CSS exit transition while immediately marking it `closing`
 * so `pointer-events: none` / `aria-hidden` apply on frame 0 and rapid re-open cancels cleanly.
 * Unmounts synchronously in JSDOM; caps exit cross-fade to 140ms under `prefers-reduced-motion: reduce`.
 */
export function usePresence(open: boolean, exitMs = 165): { present: boolean; closing: boolean } {
  const instant = isInstantExitEnvironment();
  const effectiveExitMs = prefersReducedMotion() ? Math.min(exitMs, 140) : exitMs;
  const [present, setPresent] = useState(open);

  useEffect(() => {
    if (instant) {
      setPresent(open);
      return;
    }
    if (open) {
      setPresent(true);
      return;
    }
    if (!present) return;
    const timer = window.setTimeout(() => {
      setPresent(false);
    }, effectiveExitMs);
    return () => window.clearTimeout(timer);
  }, [open, effectiveExitMs, instant, present]);

  if (instant) {
    return { present: open, closing: false };
  }
  if (open) {
    return { present: true, closing: false };
  }
  return { present, closing: present };
}

const ModalOpenContext = createContext<boolean>(true);

/** Propagates `open` state into nested `<SpringModal>` wrappers so exit animations run before unmount. */
export function ModalPresence({ open, children }: { open: boolean; children: ReactNode }) {
  return <ModalOpenContext.Provider value={open}>{children}</ModalOpenContext.Provider>;
}

/** Smooth CSS Grid `0fr <-> 1fr` accordion that mounts on open and unmounts after exit. */
export function SmoothAccordion({
  open,
  durationMs = 240,
  className,
  innerClassName,
  baseClass = "iwr-accordion",
  children,
}: {
  open: boolean;
  durationMs?: number;
  className?: string;
  innerClassName?: string;
  baseClass?: string;
  children: ReactNode;
}) {
  const instant = isInstantExitEnvironment();
  const { present, closing } = usePresence(open, durationMs);
  const [expanded, setExpanded] = useState(open);
  const rootRef = useRef<HTMLDivElement | null>(null);

  useLayoutEffect(() => {
    if (instant) {
      setExpanded(open);
      return;
    }
    if (!open || !present) {
      setExpanded(false);
      return;
    }
    if (expanded) return;
    if (rootRef.current) {
      // Commit initial `grid-template-rows: 0fr` before-change style synchronously,
      // then flip to `.iwr-accordion--open` (`1fr`) so CSS transitions animate from 0fr
      // on frame 0 AND `animations: "disabled"` screenshots settle immediately at 1fr!
      void window.getComputedStyle(rootRef.current).gridTemplateRows;
    }
    setExpanded(true);
  }, [open, present, instant, expanded]);

  if (!present) return null;

  const isExpanded = instant ? open : open && expanded && !closing;

  return (
    <div
      ref={rootRef}
      className={[
        baseClass,
        isExpanded ? `${baseClass}--open` : "",
        closing ? `${baseClass}--closing` : "",
        className ?? "",
      ]
        .filter(Boolean)
        .join(" ")}
      aria-hidden={closing || undefined}
    >
      <div className={innerClassName ? `${baseClass}__inner ${innerClassName}` : `${baseClass}__inner`}>
        {children}
      </div>
    </div>
  );
}

export interface SegmentOption<T extends string> {
  value: T;
  label: string;
  title?: string;
  icon?: ReactNode;
  disabled?: boolean;
}

export interface SegmentedControlProps<T extends string> {
  id?: string;
  ariaLabel?: string;
  groupLabel?: string;
  value: T;
  options: readonly SegmentOption<T>[];
  onChange: (value: T) => void;
  disabled?: boolean;
  size?: "sm" | "md";
  accent?: "brand" | "snug";
  className?: string;
  buttonTabIndex?: number;
}

/**
 * Accessible pill segmented control with spring-animated thumb.
 * Renders a visually-hidden synced `<select>` when `id` or `ariaLabel` is passed so
 * `<label htmlFor={id}>` and `userEvent.selectOptions(getByLabelText(...))` work identically to pointer taps.
 */
export function SegmentedControl<T extends string>(props: SegmentedControlProps<T>) {
  const { id, ariaLabel, groupLabel, value, options, onChange, disabled = false, size = "md", accent = "brand", className, buttonTabIndex } = props;
  const count = Math.max(1, options.length);
  const activeIdx = Math.max(
    0,
    options.findIndex((o) => o.value === value),
  );
  const padPx = size === "sm" ? 4 : 6;

  const trackCls = [
    "iwr-segmented",
    size === "sm" ? "iwr-segmented--sm" : "",
    accent === "snug" ? "iwr-segmented--snug" : "",
  ]
    .filter(Boolean)
    .join(" ");

  return (
    <div className={className ? `iwr-segmented-wrap ${className}` : "iwr-segmented-wrap"}>
      {id || ariaLabel ? (
        <select
          id={id}
          aria-label={ariaLabel}
          className="iwr-sr-only"
          tabIndex={-1}
          disabled={disabled}
          value={value}
          onChange={(e) => onChange(e.target.value as T)}
        >
          {options.map((opt) => (
            <option key={opt.value} value={opt.value} disabled={opt.disabled}>
              {opt.label}
            </option>
          ))}
        </select>
      ) : null}
      <div
        className={trackCls}
        role="group"
        aria-label={groupLabel}
        style={{ gridTemplateColumns: `repeat(${count}, minmax(0, 1fr))` }}
      >
        <div
          className="iwr-segmented__thumb"
          aria-hidden
          style={{
            width: `calc((100% - ${padPx}px) / ${count})`,
            transform: `translateX(${activeIdx * 100}%)`,
          }}
        />
        {options.map((opt) => {
          const active = opt.value === value;
          return (
            <button
              key={opt.value}
              type="button"
              tabIndex={buttonTabIndex}
              className={active ? "iwr-segmented__btn iwr-segmented__btn--active" : "iwr-segmented__btn"}
              aria-pressed={active}
              title={opt.title ?? opt.label}
              disabled={disabled || opt.disabled}
              onClick={() => onChange(opt.value)}
            >
              {opt.icon}
              <span>{opt.label}</span>
            </button>
          );
        })}
      </div>
    </div>
  );
}

export interface SelectOption<T extends string> {
  value: T;
  label: string;
  hint?: string;
  disabled?: boolean;
}

export interface SelectPopoverProps<T extends string> {
  id?: string;
  ariaLabel?: string;
  value: T;
  options: readonly SelectOption<T>[];
  onChange: (value: T) => void;
  disabled?: boolean;
  className?: string;
}

/**
 * Custom popover dropdown with a visually-hidden synced `<select>` for `<label>` / screen-reader / test compatibility.
 */
export function SelectPopover<T extends string>(props: SelectPopoverProps<T>) {
  const { id, ariaLabel, value, options, onChange, disabled = false, className } = props;
  const [open, setOpen] = useState(false);
  const { present: menuPresent, closing: menuClosing } = usePresence(open, 130);
  const wrapRef = useRef<HTMLDivElement | null>(null);
  const selected = options.find((o) => o.value === value) ?? options[0];

  useEffect(() => {
    if (!open) return;
    const onPointer = (e: MouseEvent) => {
      if (wrapRef.current && !wrapRef.current.contains(e.target as Node)) {
        setOpen(false);
      }
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        e.stopPropagation();
        e.stopImmediatePropagation();
        setOpen(false);
      }
    };
    window.addEventListener("mousedown", onPointer);
    window.addEventListener("keydown", onKey, true);
    return () => {
      window.removeEventListener("mousedown", onPointer);
      window.removeEventListener("keydown", onKey, true);
    };
  }, [open]);

  return (
    <div ref={wrapRef} className={className ? `iwr-select-wrap ${className}` : "iwr-select-wrap"}>
      {id || ariaLabel ? (
        <select
          id={id}
          aria-label={ariaLabel}
          className="iwr-sr-only"
          tabIndex={-1}
          disabled={disabled}
          value={value}
          onChange={(e) => onChange(e.target.value as T)}
        >
          {options.map((opt) => (
            <option key={opt.value} value={opt.value} disabled={opt.disabled}>
              {opt.label}
            </option>
          ))}
        </select>
      ) : null}
      <button
        type="button"
        className="iwr-select-trigger"
        aria-label={ariaLabel}
        aria-haspopup="listbox"
        aria-expanded={open}
        disabled={disabled}
        onClick={() => setOpen((prev) => !prev)}
      >
        <span>{selected?.label ?? value}</span>
        <ChevronDown
          size={15}
          aria-hidden
          className={open ? "iwr-select-trigger__chevron iwr-select-trigger__chevron--open" : "iwr-select-trigger__chevron"}
        />
      </button>
      {menuPresent ? (
        <div
          className={menuClosing ? "iwr-select-menu iwr-select-menu--closing" : "iwr-select-menu"}
          role="listbox"
          aria-hidden={menuClosing || undefined}
        >
          {options.map((opt) => {
            const active = opt.value === value;
            return (
              <button
                key={opt.value}
                type="button"
                role="option"
                aria-selected={active}
                disabled={opt.disabled}
                className={active ? "iwr-select-option iwr-select-option--active" : "iwr-select-option"}
                onClick={() => {
                  onChange(opt.value);
                  setOpen(false);
                }}
              >
                <span>{opt.label}</span>
                {opt.hint ? <span className="iwr-select-option__hint">{opt.hint}</span> : null}
                {active ? <Check size={14} aria-hidden /> : null}
              </button>
            );
          })}
        </div>
      ) : null}
    </div>
  );
}

export interface QrCodeSvgProps {
  value: string;
  size?: number;
  margin?: number;
  className?: string;
  "data-testid"?: string;
  ariaLabel?: string;
}

/** Pure zero-dependency SVG QR renderer backed by `@iwr/protocol` `encodeQr`. */
export function QrCodeSvg(props: QrCodeSvgProps) {
  const { value, size = 184, margin = 2, className, ariaLabel } = props;

  const qr = useMemo(() => {
    try {
      return encodeQr(value || "iwr://connect");
    } catch {
      return encodeQr("iwr://connect");
    }
  }, [value]);

  const pathData = useMemo(() => {
    const parts: string[] = [];
    const n = qr.size;
    for (let r = 0; r < n; r++) {
      for (let c = 0; c < n; c++) {
        if (qr.modules[r * n + c]) {
          parts.push(`M${c + margin} ${r + margin}h1v1h-1z`);
        }
      }
    }
    return parts.join("");
  }, [qr, margin]);

  const viewSize = qr.size + margin * 2;

  return (
    <svg
      data-testid={props["data-testid"]}
      className={className ? `iwr-qr-svg ${className}` : "iwr-qr-svg"}
      width={size}
      height={size}
      viewBox={`0 0 ${viewSize} ${viewSize}`}
      role="img"
      aria-label={ariaLabel ?? "QR Code"}
    >
      <rect width={viewSize} height={viewSize} rx={1.5} fill="#ffffff" />
      <path d={pathData} fill="#0f172a" shapeRendering="crispEdges" />
    </svg>
  );
}

const FOCUSABLE_SELECTOR =
  'a[href], button:not([disabled]), input:not([disabled]), select:not([disabled]), textarea:not([disabled]), [tabindex]:not([tabindex="-1"])';

function useDialogFocus(
  active: boolean,
  dialogRef: RefObject<HTMLDivElement | null>,
  onClose: () => void,
) {
  const onCloseRef = useRef(onClose);
  onCloseRef.current = onClose;

  useEffect(() => {
    if (!active) return;
    const prevFocused = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    const dialogEl = dialogRef.current;
    if (dialogEl && !dialogEl.contains(document.activeElement)) {
      dialogEl.focus();
    }

    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        onCloseRef.current();
        return;
      }
      if (e.key !== "Tab" || !dialogEl) return;
      const focusables = Array.from(dialogEl.querySelectorAll<HTMLElement>(FOCUSABLE_SELECTOR)).filter(
        (el) => !el.closest("[aria-hidden='true'], .iwr-sr-only"),
      );
      if (focusables.length === 0) {
        e.preventDefault();
        dialogEl.focus();
        return;
      }
      const first = focusables[0];
      const last = focusables[focusables.length - 1];
      if (!first || !last) return;
      const current = document.activeElement;
      if (e.shiftKey) {
        if (current === first || !dialogEl.contains(current) || current === dialogEl) {
          e.preventDefault();
          last.focus();
        }
      } else if (current === last || !dialogEl.contains(current)) {
        e.preventDefault();
        first.focus();
      }
    };

    window.addEventListener("keydown", onKey);
    return () => {
      window.removeEventListener("keydown", onKey);
      if (prevFocused && prevFocused.isConnected) {
        prevFocused.focus();
      }
    };
  }, [active, dialogRef]);
}

export interface SpringModalProps {
  open?: boolean;
  title: string;
  subtitle?: string;
  headerIcon?: ReactNode;
  onClose: () => void;
  width?: number | string;
  children: ReactNode;
  className?: string;
}

export function SpringModal(props: SpringModalProps) {
  const t = useT();
  const titleId = useId();
  const dialogRef = useRef<HTMLDivElement | null>(null);
  const ctxOpen = useContext(ModalOpenContext);
  const { open = ctxOpen, title, subtitle, headerIcon, onClose, width, children, className } = props;
  const { present, closing } = usePresence(open, 165);

  useDialogFocus(open && present, dialogRef, onClose);

  if (!present) return null;

  const modalNode = (
    <div
      className={closing ? "iwr-modal-backdrop iwr-modal-backdrop--closing" : "iwr-modal-backdrop"}
      aria-hidden={closing || undefined}
      onMouseDown={(e) => {
        if (!closing && e.target === e.currentTarget) onClose();
      }}
    >
      <div
        ref={dialogRef}
        tabIndex={-1}
        className={["iwr-modal", closing ? "iwr-modal--closing" : "", className ?? ""].filter(Boolean).join(" ")}
        style={width !== undefined ? { width } : undefined}
        role="dialog"
        aria-modal="true"
        aria-labelledby={titleId}
      >
        <div className="iwr-modal__header">
          <div className="iwr-modal__header-main">
            {headerIcon ? <div className="iwr-modal__icon">{headerIcon}</div> : null}
            <h2 id={titleId} className="iwr-modal__title">
              {title}
            </h2>
          </div>
          <button
            type="button"
            className="iwr-icon-btn"
            aria-label={t("common.closeDialog")}
            title={t("common.close")}
            onClick={onClose}
          >
            <X size={16} aria-hidden />
          </button>
        </div>
        {subtitle ? <p className="iwr-modal__subtitle">{subtitle}</p> : null}
        {children}
      </div>
    </div>
  );

  return typeof document !== "undefined" && document.body ? createPortal(modalNode, document.body) : modalNode;
}

export interface BottomSheetProps {
  title?: string;
  headerExtra?: ReactNode;
  open?: boolean;
  onClose: () => void;
  children: ReactNode;
  className?: string;
}

export function BottomSheet(props: BottomSheetProps) {
  const t = useT();
  const titleId = useId();
  const sheetRef = useRef<HTMLDivElement | null>(null);
  const { title, headerExtra, open = true, onClose, children, className } = props;
  const { present, closing } = usePresence(open, 210);

  useDialogFocus(open && present, sheetRef, onClose);

  if (!present) return null;

  return (
    <div
      className={closing ? "iwr-sheet-backdrop iwr-sheet-backdrop--closing" : "iwr-sheet-backdrop"}
      aria-hidden={closing || undefined}
      onMouseDown={(e) => {
        if (!closing && e.target === e.currentTarget) onClose();
      }}
    >
      <div
        ref={sheetRef}
        tabIndex={-1}
        className={["iwr-sheet", closing ? "iwr-sheet--closing" : "", className ?? ""].filter(Boolean).join(" ")}
        role="dialog"
        aria-modal="true"
        aria-labelledby={title ? titleId : undefined}
      >
        <div className="iwr-sheet__grabber" aria-hidden />
        {title ? (
          <div className="iwr-sheet__header">
            <h2 id={titleId} className="iwr-sheet__title">
              {title}
            </h2>
            <div className="iwr-sheet__header-actions">
              {headerExtra}
              <button
                type="button"
                className="iwr-icon-btn"
                aria-label={t("common.closeDialog")}
                title={t("common.close")}
                onClick={onClose}
              >
                <X size={18} aria-hidden />
              </button>
            </div>
          </div>
        ) : null}
        {children}
      </div>
    </div>
  );
}

export interface StatusPillProps {
  tone?: "neutral" | "online" | "warning" | "danger" | "brand" | "snug";
  dot?: boolean;
  pulse?: boolean;
  icon?: ReactNode;
  children: ReactNode;
  className?: string;
}

export function StatusPill(props: StatusPillProps) {
  const { tone = "neutral", dot = false, pulse = false, icon, children, className } = props;
  const cls = [
    "iwr-pill",
    tone !== "neutral" ? `iwr-pill--${tone}` : "",
    className ?? "",
  ]
    .filter(Boolean)
    .join(" ");

  return (
    <span className={cls}>
      {dot ? <span className={pulse ? "iwr-pill__dot iwr-pill__dot--pulse" : "iwr-pill__dot"} aria-hidden /> : null}
      {icon}
      {children}
    </span>
  );
}

export interface EmptyStateProps {
  icon?: ReactNode;
  title: string;
  description?: string;
  action?: ReactNode;
  compact?: boolean;
}

export function EmptyState(props: EmptyStateProps) {
  const { icon, title, description, action, compact = false } = props;
  return (
    <div className={compact ? "iwr-empty-state iwr-empty-state--compact" : "iwr-empty-state"}>
      <div className="iwr-empty-state__art" aria-hidden>
        {icon ?? <BlinkyScene kind="lan-empty" size={compact ? "xs" : "sm"} />}
      </div>
      <p className="iwr-empty-state__title">{title}</p>
      {description ? <p className="iwr-empty-state__desc">{description}</p> : null}
      {action}
    </div>
  );
}

export interface OdometerCodeProps {
  value: string;
  masked?: boolean;
  className?: string;
}

const REEL_DIGITS = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9] as const;

/**
 * Slot-machine vertical odometer digit display for numeric connection passcodes.
 * Keeps a single `.iwr-sr-only` text node so screen readers and `getByText(code)` see the exact string.
 */
export function OdometerCode({ value, masked = false, className }: OdometerCodeProps) {
  const cls = className ? `iwr-odometer ${className}` : "iwr-odometer";
  if (masked || !/^\d+$/.test(value)) {
    return <span className={cls}>{masked ? "••••••" : value}</span>;
  }
  const digits = value.split("");
  const insertGapAt = digits.length === 6 ? 3 : -1;
  return (
    <span className={cls}>
      <span className="iwr-sr-only">{value}</span>
      <span className="iwr-odometer__visual" aria-hidden="true">
        {digits.map((ch, idx) => {
          const d = Number(ch);
          return (
            <span
              key={idx}
              className={idx === insertGapAt ? "iwr-odometer__slot iwr-odometer__slot--gap" : "iwr-odometer__slot"}
            >
              <span
                className="iwr-odometer__reel"
                style={{ transform: `translateY(-${d * 1.25}em)`, transitionDelay: `${idx * 22}ms` }}
              >
                {REEL_DIGITS.map((n) => (
                  <span key={n}>{n}</span>
                ))}
              </span>
            </span>
          );
        })}
      </span>
    </span>
  );
}
