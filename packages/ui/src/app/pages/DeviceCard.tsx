import { useCallback, useEffect, useId, useLayoutEffect, useRef, useState, type ReactNode } from "react";
import { createPortal } from "react-dom";
import { MoreHorizontal } from "lucide-react";
import type { Platform } from "@iwr/protocol";
import { useT } from "../../shared/i18n";
import { usePresence } from "../../shared/primitives";
import { IconButton, PlatformIcon } from "../components";
import { shortFingerprint } from "../format";
import { MobileDeviceLiveBadge } from "../MobileDeviceLiveBadge";
import type { MobilePooledSession } from "../mobileSessionTypes";

export const DEVICES_NARROW_BREAKPOINT = 640;
export const DEVICES_ULTRA_COMPACT_BREAKPOINT = 360;

export function useViewportWidth(): number {
  const [width, setWidth] = useState<number>(() =>
    typeof window !== "undefined" ? window.innerWidth : 1024,
  );

  useEffect(() => {
    if (typeof window === "undefined") return;
    const sync = () => setWidth(window.innerWidth);
    sync();
    window.addEventListener("resize", sync);
    return () => window.removeEventListener("resize", sync);
  }, []);

  return width;
}

export interface DeviceActionSpec {
  readonly id: string;
  readonly label: string;
  readonly title?: string;
  readonly icon: ReactNode;
  readonly onClick: () => void;
  readonly disabled?: boolean;
  readonly danger?: boolean;
  readonly active?: boolean;
  readonly snug?: boolean;
  readonly wake?: boolean;
  /** Optional visible text label when rendered as an inline pill button (e.g. desktop / tablet Wake button). */
  readonly textLabel?: string;
  readonly dividerBefore?: boolean;
}

export function DeviceOverflowMenu({
  items,
  iconSize,
}: {
  readonly items: readonly DeviceActionSpec[];
  readonly iconSize: number;
}) {
  const t = useT();
  const [open, setOpen] = useState(false);
  const { present, closing } = usePresence(open, 130);
  const triggerRef = useRef<HTMLButtonElement | null>(null);
  const menuRef = useRef<HTMLDivElement | null>(null);
  const menuId = useId();
  const [pos, setPos] = useState<{ top: number; left: number; placedAbove: boolean }>({
    top: 0,
    left: 0,
    placedAbove: false,
  });

  const updatePosition = useCallback(() => {
    const trigger = triggerRef.current;
    if (!trigger || typeof window === "undefined") return;
    const rect = trigger.getBoundingClientRect();
    const menuEl = menuRef.current;
    const menuWidth = menuEl ? Math.max(menuEl.offsetWidth, 176) : 188;
    const menuHeight = menuEl ? menuEl.offsetHeight : items.length * 42 + 12;
    const pad = 12;
    const gap = 6;
    const vw = window.innerWidth;
    const vh = window.innerHeight;

    const spaceBelow = vh - rect.bottom - pad;
    const spaceAbove = rect.top - pad;
    const placedAbove = spaceBelow < menuHeight + gap && spaceAbove > spaceBelow;

    const rawTop = placedAbove ? rect.top - menuHeight - gap : rect.bottom + gap;
    const top = Math.max(pad, Math.min(rawTop, Math.max(pad, vh - menuHeight - pad)));
    const preferredLeft = rect.right - menuWidth;
    const left = Math.max(pad, Math.min(preferredLeft, Math.max(pad, vw - menuWidth - pad)));
    setPos({ top, left, placedAbove });
  }, [items.length]);

  useLayoutEffect(() => {
    if (!open || !present) return;
    updatePosition();
  }, [open, present, updatePosition]);

  useEffect(() => {
    if (!open) return;

    const closeAndRestore = (restoreFocus: boolean) => {
      setOpen(false);
      if (restoreFocus) {
        triggerRef.current?.focus();
      }
    };

    const onPointerDown = (e: MouseEvent | PointerEvent) => {
      const target = e.target as Node | null;
      if (!target) return;
      if (triggerRef.current?.contains(target) || menuRef.current?.contains(target)) return;
      closeAndRestore(false);
    };

    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        e.stopPropagation();
        closeAndRestore(true);
        return;
      }
      const menuEl = menuRef.current;
      if (!menuEl) return;
      const enabledItems = Array.from(
        menuEl.querySelectorAll<HTMLButtonElement>('[role="menuitem"]:not(:disabled)'),
      );
      if (enabledItems.length === 0) return;
      const idx = enabledItems.indexOf(document.activeElement as HTMLButtonElement);
      if (e.key === "ArrowDown") {
        e.preventDefault();
        enabledItems[(idx + 1 + enabledItems.length) % enabledItems.length]?.focus();
      } else if (e.key === "ArrowUp") {
        e.preventDefault();
        enabledItems[(idx - 1 + enabledItems.length) % enabledItems.length]?.focus();
      } else if (e.key === "Home") {
        e.preventDefault();
        enabledItems[0]?.focus();
      } else if (e.key === "End") {
        e.preventDefault();
        enabledItems[enabledItems.length - 1]?.focus();
      }
    };

    const onScroll = () => {
      const trigger = triggerRef.current;
      if (!trigger) return;
      const rect = trigger.getBoundingClientRect();
      if (rect.bottom < 0 || rect.top > window.innerHeight) {
        closeAndRestore(false);
        return;
      }
      updatePosition();
    };

    const onResize = () => {
      closeAndRestore(false);
    };

    window.addEventListener("pointerdown", onPointerDown, true);
    window.addEventListener("mousedown", onPointerDown, true);
    window.addEventListener("keydown", onKeyDown, true);
    window.addEventListener("resize", onResize);
    window.addEventListener("scroll", onScroll, true);
    return () => {
      window.removeEventListener("pointerdown", onPointerDown, true);
      window.removeEventListener("mousedown", onPointerDown, true);
      window.removeEventListener("keydown", onKeyDown, true);
      window.removeEventListener("resize", onResize);
      window.removeEventListener("scroll", onScroll, true);
    };
  }, [open, updatePosition]);

  if (items.length === 0) return null;

  const menuLabel = t("app.devices.moreActions");
  const menuNode = present ? (
    <div
      ref={menuRef}
      id={menuId}
      role="menu"
      aria-label={menuLabel}
      aria-hidden={closing || undefined}
      className={[
        "iwr-device-menu",
        pos.placedAbove ? "iwr-device-menu--above" : "",
        closing ? "iwr-device-menu--closing" : "",
      ]
        .filter(Boolean)
        .join(" ")}
      style={{ top: pos.top, left: pos.left }}
    >
      {items.map((item, index) => (
        <div key={item.id} className="iwr-device-menu__group">
          {item.dividerBefore && index > 0 ? (
            <div className="iwr-device-menu__sep" role="separator" />
          ) : null}
          <button
            type="button"
            role="menuitem"
            className={[
              "iwr-device-menu__item",
              item.danger ? "iwr-device-menu__item--danger" : "",
              item.active ? "iwr-device-menu__item--active" : "",
            ]
              .filter(Boolean)
              .join(" ")}
            disabled={item.disabled}
            title={item.title}
            onClick={() => {
              setOpen(false);
              item.onClick();
            }}
          >
            <span className="iwr-device-menu__icon" aria-hidden="true">
              {item.icon}
            </span>
            <span className="iwr-device-menu__label">{item.label}</span>
          </button>
        </div>
      ))}
    </div>
  ) : null;

  return (
    <>
      <button
        ref={triggerRef}
        type="button"
        className={
          open
            ? "iwr-icon-btn iwr-icon-btn--compact iwr-device-more-btn iwr-device-more-btn--open"
            : "iwr-icon-btn iwr-icon-btn--compact iwr-device-more-btn"
        }
        aria-label={menuLabel}
        title={menuLabel}
        aria-haspopup="menu"
        aria-expanded={open}
        aria-controls={open ? menuId : undefined}
        onClick={() => setOpen((prev) => !prev)}
      >
        <MoreHorizontal size={iconSize} aria-hidden />
      </button>
      {menuNode && typeof document !== "undefined" ? createPortal(menuNode, document.body) : null}
    </>
  );
}

export interface DeviceCardItemProps {
  readonly displayName: string;
  readonly platform: Platform;
  readonly primaryAddr: string;
  readonly fingerprint?: string;
  readonly mac?: string;
  readonly note?: string;
  readonly online?: boolean;
  readonly guardBadge?: ReactNode;
  readonly liveSessions: readonly MobilePooledSession[];
  readonly onCopyFingerprint: (fp: string) => void;
  /** Compact unified 2-row card presentation (mobile shell or narrow web viewport). */
  readonly unifiedCard: boolean;
  /** True when native mobile shell (larger icons & touch scale). */
  readonly isMobile: boolean;
  /** Secondary quick actions rendered directly on Row 2 (before overflow trigger). */
  readonly inlineActions: readonly DeviceActionSpec[];
  /** Actions folded into the `...` overflow menu on compact widths. */
  readonly overflowActions: readonly DeviceActionSpec[];
  /** Primary Connect / Resume action element. */
  readonly primaryAction: ReactNode;
  /** On wide desktop, optional trailing actions placed after primaryAction to preserve desktop order. */
  readonly desktopTrailingActions?: readonly DeviceActionSpec[];
}

function renderActionButton(action: DeviceActionSpec, isMobile: boolean, unifiedCard: boolean) {
  if (action.textLabel) {
    return (
      <button
        key={action.id}
        type="button"
        className={
          action.wake
            ? "iwr-btn iwr-btn--small iwr-btn--compact iwr-device-wake-btn"
            : "iwr-btn iwr-btn--small iwr-btn--compact"
        }
        disabled={action.disabled}
        title={action.title ?? action.label}
        onClick={action.onClick}
      >
        {action.icon}
        {action.textLabel}
      </button>
    );
  }

  const classes = [
    "iwr-icon-btn--compact",
    action.active ? "iwr-icon-btn--saved" : "",
    action.danger ? "iwr-icon-btn--danger" : "",
    action.snug && !isMobile && !unifiedCard ? "iwr-icon-btn--snug" : "",
    action.wake ? "iwr-icon-btn--wake" : "",
  ]
    .filter(Boolean)
    .join(" ");

  return (
    <IconButton
      key={action.id}
      label={action.label}
      title={action.title}
      className={classes}
      disabled={action.disabled}
      onClick={action.onClick}
    >
      {action.icon}
    </IconButton>
  );
}

export function DeviceCardItem(props: DeviceCardItemProps) {
  const {
    displayName,
    platform,
    primaryAddr,
    fingerprint,
    mac,
    note,
    online = false,
    guardBadge,
    liveSessions,
    onCopyFingerprint,
    unifiedCard,
    isMobile,
    inlineActions,
    overflowActions,
    primaryAction,
    desktopTrailingActions,
  } = props;
  const t = useT();
  const moreIconSize = isMobile ? 17 : unifiedCard ? 16 : 13;

  return (
    <li className={unifiedCard ? "iwr-list__item iwr-device-card iwr-device-card--unified" : "iwr-list__item iwr-device-card"}>
      <div className="iwr-list__main iwr-list__main--static">
        <span className={online ? "iwr-device-avatar iwr-device-avatar--online" : "iwr-device-avatar"}>
          <PlatformIcon platform={platform} size={isMobile ? 18 : unifiedCard ? 16 : 13} />
          {online ? <span className="iwr-device-avatar__dot" aria-hidden="true" /> : null}
        </span>
        <div className="iwr-list__meta">
          <div className="iwr-list__name-row">
            <span className="iwr-list__name" title={displayName}>
              {displayName}
            </span>
            {guardBadge}
            <MobileDeviceLiveBadge sessions={liveSessions} />
          </div>
          <div className="iwr-list__sub-row">
            <span className="iwr-list__sub iwr-tabular" title={primaryAddr}>
              {primaryAddr}
            </span>
            {fingerprint ? (
              <button
                type="button"
                className="iwr-list__fp--btn iwr-tabular"
                aria-label={`${t("app.devices.copyFingerprint")}: ${shortFingerprint(fingerprint)}`}
                title={t("app.devices.copyFingerprint")}
                onClick={() => onCopyFingerprint(fingerprint)}
              >
                <span className="iwr-list__fp-pill">{shortFingerprint(fingerprint)}</span>
              </button>
            ) : null}
            {mac ? <span className="iwr-list__fp-pill iwr-tabular">{mac}</span> : null}
            {note ? (
              <span className="iwr-list__note" title={note}>
                {note}
              </span>
            ) : null}
          </div>
        </div>
      </div>

      {unifiedCard ? (
        <div className="iwr-list__actions iwr-device-card__actions">
          <div className="iwr-device-card__actions-left">
            {inlineActions.map((action) => renderActionButton(action, isMobile, true))}
            {overflowActions.length > 0 ? (
              <DeviceOverflowMenu items={overflowActions} iconSize={moreIconSize} />
            ) : null}
          </div>
          <div className="iwr-device-card__actions-right">{primaryAction}</div>
        </div>
      ) : (
        <div className="iwr-list__actions">
          {inlineActions.map((action) => renderActionButton(action, isMobile, false))}
          {primaryAction}
          {desktopTrailingActions?.map((action) => renderActionButton(action, isMobile, false))}
        </div>
      )}
    </li>
  );
}
