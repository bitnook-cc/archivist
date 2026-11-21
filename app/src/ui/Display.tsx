import type { HTMLAttributes, ReactNode } from "react";

export type Tone = "neutral" | "primary" | "success" | "warning" | "danger" | "accent";

export function Badge({ tone = "neutral", children, icon, className }: { tone?: Tone; children: ReactNode; icon?: ReactNode; className?: string }) {
  return (
    <span className={["badge", `badge--${tone}`, className].filter(Boolean).join(" ")}>
      {icon}
      {children}
    </span>
  );
}

/** Small numeric count, used in sidebars and tabs. */
export function Count({ value, tone = "neutral" }: { value: number | undefined; tone?: "neutral" | "primary" | "accent" }) {
  if (value == null) return null;
  return <span className={`count count--${tone}`}>{value.toLocaleString()}</span>;
}

export function Card({ className, interactive, selected, ...rest }: HTMLAttributes<HTMLDivElement> & { interactive?: boolean; selected?: boolean }) {
  return (
    <div
      className={["card", interactive && "card--interactive", selected && "is-selected", className].filter(Boolean).join(" ")}
      {...rest}
    />
  );
}

export function EmptyState({
  icon,
  title,
  children,
  action,
  compact,
}: {
  icon?: ReactNode;
  title: string;
  children?: ReactNode;
  action?: ReactNode;
  compact?: boolean;
}) {
  return (
    <div className={["empty", compact && "empty--compact"].filter(Boolean).join(" ")} role="status">
      {icon && <div className="empty__icon" aria-hidden>{icon}</div>}
      <h2 className="empty__title">{title}</h2>
      {children && <p className="empty__text">{children}</p>}
      {action && <div className="empty__action">{action}</div>}
    </div>
  );
}

export function ProgressBar({ value, max = 1, label, tone = "primary", size = "md" }: { value?: number; max?: number; label?: string; tone?: "primary" | "success"; size?: "sm" | "md" }) {
  const indeterminate = value == null;
  const pct = indeterminate ? 0 : Math.max(0, Math.min(100, (value / max) * 100));
  return (
    <div
      className={["progress", `progress--${tone}`, `progress--${size}`, indeterminate && "progress--indeterminate"].filter(Boolean).join(" ")}
      role="progressbar"
      aria-label={label}
      aria-valuemin={0}
      aria-valuemax={indeterminate ? undefined : max}
      aria-valuenow={indeterminate ? undefined : value}
    >
      <div className="progress__bar" style={indeterminate ? undefined : { width: `${pct}%` }} />
    </div>
  );
}

export function Spinner({ size = 16, label }: { size?: number; label?: string }) {
  return (
    <svg className="spinner" width={size} height={size} viewBox="0 0 24 24" role={label ? "img" : undefined} aria-label={label} aria-hidden={label ? undefined : true}>
      <circle cx="12" cy="12" r="9.5" fill="none" stroke="currentColor" strokeOpacity="0.2" strokeWidth="3" />
      <path d="M12 2.5a9.5 9.5 0 0 1 9.5 9.5" fill="none" stroke="currentColor" strokeWidth="3" strokeLinecap="round" />
    </svg>
  );
}

/** Centered spinner for loading areas. */
export function Loading({ label = "Loading…" }: { label?: string }) {
  return (
    <div className="loading" role="status">
      <Spinner size={20} />
      <span>{label}</span>
    </div>
  );
}

export function Kbd({ children }: { children: ReactNode }) {
  return <kbd>{children}</kbd>;
}
