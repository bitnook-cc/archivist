import { ChevronRight } from "lucide-react";
import type { ReactNode } from "react";
import { Count } from "./Display";
import { Truncate } from "./Tooltip";

/** sidebar | content | optional inspector */
export function SplitView({
  sidebar,
  children,
  inspector,
  inspectorCollapsed = false,
}: {
  sidebar: ReactNode;
  children: ReactNode;
  inspector?: ReactNode;
  /** The inspector is collapsed to a thin strip (always beside the content, never floating). */
  inspectorCollapsed?: boolean;
}) {
  return (
    <div className={["split", inspector ? (inspectorCollapsed ? "split--inspector-collapsed" : "split--with-inspector") : ""].filter(Boolean).join(" ")}>
      <aside className="split__sidebar">{sidebar}</aside>
      <main className="split__content">{children}</main>
      {inspector && <aside className="split__inspector" aria-label="Details">{inspector}</aside>}
    </div>
  );
}

export function Sidebar({ children, footer, header }: { children: ReactNode; footer?: ReactNode; header?: ReactNode }) {
  return (
    <nav className="sidebar" aria-label="Library">
      {header && <div className="sidebar__header">{header}</div>}
      <div className="sidebar__scroll">{children}</div>
      {footer && <div className="sidebar__footer">{footer}</div>}
    </nav>
  );
}

export function SidebarSection({ title, children, action }: { title?: string; children: ReactNode; action?: ReactNode }) {
  return (
    <section className="sidebar__section">
      {title && (
        <div className="sidebar__heading">
          <h3>{title}</h3>
          {action}
        </div>
      )}
      <ul className="sidebar__list" role="list">
        {children}
      </ul>
    </section>
  );
}

export interface SidebarItemProps {
  label: string;
  icon?: ReactNode;
  count?: number;
  countTone?: "neutral" | "primary" | "accent";
  active?: boolean;
  onClick: () => void;
  depth?: number;
  /** undefined = not expandable */
  expanded?: boolean;
  onToggle?: () => void;
  muted?: boolean;
  /** Set as `data-key` on the row, to tell rows apart in a right-click menu. */
  dataKey?: string;
  /** Shown when hovering the row (e.g. a folder's full path). */
  title?: string;
  /**
   * In a tree where some rows at this level expand and others don't: keep the room of the
   * expand arrow, so rows of one level line up whether they have children or not.
   */
  alignLeaf?: boolean;
}

export function SidebarItem({ label, icon, count, countTone, active, onClick, depth = 0, expanded, onToggle, muted, dataKey, title, alignLeaf }: SidebarItemProps) {
  const expandable = expanded !== undefined;
  return (
    <li className="sidebar__li" data-key={dataKey} title={title}>
      <div
        className={["sidebar__item", active && "is-active", muted && "is-muted"].filter(Boolean).join(" ")}
        style={{ paddingLeft: 8 + depth * 14 }}
      >
        {expandable ? (
          <button
            type="button"
            className={["sidebar__disclosure", expanded && "is-open"].filter(Boolean).join(" ")}
            aria-label={expanded ? `Collapse ${label}` : `Expand ${label}`}
            aria-expanded={expanded}
            tabIndex={-1}
            onClick={onToggle}
          >
            <ChevronRight size={12} />
          </button>
        ) : depth > 0 || alignLeaf ? (
          <span className="sidebar__disclosure-spacer" />
        ) : null}
        <button
          type="button"
          className="sidebar__btn"
          aria-current={active ? "page" : undefined}
          aria-expanded={expandable ? expanded : undefined}
          onClick={onClick}
          onKeyDown={(e) => {
            if (!expandable) return;
            if (e.key === "ArrowRight" && !expanded) { e.preventDefault(); onToggle?.(); }
            if (e.key === "ArrowLeft" && expanded) { e.preventDefault(); onToggle?.(); }
          }}
        >
          {icon && <span className="sidebar__icon" aria-hidden>{icon}</span>}
          <Truncate className="sidebar__label" side="right">{label}</Truncate>
          {count != null && count > 0 && <Count value={count} tone={countTone} />}
        </button>
      </div>
    </li>
  );
}

export function Toolbar({ children }: { children: ReactNode }) {
  return <div className="toolbar" role="toolbar">{children}</div>;
}

export const Spacer = () => <div className="spacer" />;
