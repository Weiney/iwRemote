import { useId, type ReactNode } from "react";
import { Globe, Laptop, Monitor, Smartphone, Terminal } from "lucide-react";
import type { Platform } from "@iwr/protocol";
import { SpringModal } from "../shared/primitives";

export function Dialog(props: {
  title: string;
  subtitle?: string;
  headerIcon?: ReactNode;
  width?: number | string;
  onClose: () => void;
  children: ReactNode;
}) {
  return (
    <SpringModal
      title={props.title}
      subtitle={props.subtitle}
      headerIcon={props.headerIcon}
      width={props.width}
      onClose={props.onClose}
    >
      {props.children}
    </SpringModal>
  );
}

/** Label + control stacked vertically; `children` receives the id to put on the control. */
export function Field(props: { label: string; error?: string | null; children: (id: string) => ReactNode }) {
  const id = useId();
  return (
    <div className="iwr-field">
      <label className="iwr-field__label" htmlFor={id}>
        {props.label}
      </label>
      {props.children(id)}
      {props.error ? (
        <div className="iwr-field__error" role="alert">
          {props.error}
        </div>
      ) : null}
    </div>
  );
}

export function IconButton(props: { label: string; title?: string; onClick: () => void; children: ReactNode; className?: string; disabled?: boolean }) {
  return (
    <button
      type="button"
      className={props.className ? `iwr-icon-btn ${props.className}` : "iwr-icon-btn"}
      aria-label={props.label}
      title={props.title ?? props.label}
      disabled={props.disabled}
      onClick={props.onClick}
    >
      {props.children}
    </button>
  );
}

export function PlatformIcon({ platform, size = 18 }: { platform: Platform; size?: number }) {
  switch (platform) {
    case "macos":
      return <Laptop size={size} aria-hidden />;
    case "ios":
    case "android":
      return <Smartphone size={size} aria-hidden />;
    case "linux":
      return <Terminal size={size} aria-hidden />;
    case "web":
      return <Globe size={size} aria-hidden />;
    default:
      return <Monitor size={size} aria-hidden />;
  }
}

export function Switch(props: {
  id?: string;
  ariaLabel?: string;
  checked: boolean;
  onChange: (checked: boolean) => void;
  disabled?: boolean;
  accent?: "brand" | "snug";
}) {
  return (
    <button
      id={props.id}
      type="button"
      role="switch"
      aria-checked={props.checked}
      aria-label={props.ariaLabel}
      disabled={props.disabled}
      className={props.accent === "snug" ? "iwr-switch iwr-switch--snug" : "iwr-switch"}
      onClick={() => props.onChange(!props.checked)}
    >
      <span className="iwr-switch__track" aria-hidden="true">
        <span className="iwr-switch__thumb" />
      </span>
    </button>
  );
}
