import * as CM from "@radix-ui/react-context-menu";
import { useState, type MouseEvent, type ReactElement } from "react";
import type { MenuEntry } from "./Menu";

/**
 * A right-click menu over `children`, styled like the app's other menus. `entriesFor` gets the
 * element that was right-clicked and returns what to offer there, or null for no menu (the
 * webview's own menu is suppressed too, so nothing appears). One menu serves a whole list,
 * which matters for virtualized grids.
 */
export function ContextMenu({ children, entriesFor }: { children: ReactElement; entriesFor: (target: HTMLElement) => MenuEntry[] | null }) {
  const [entries, setEntries] = useState<MenuEntry[]>([]);
  const onContextMenu = (e: MouseEvent) => {
    const found = e.target instanceof HTMLElement ? entriesFor(e.target) : null;
    if (!found?.length) {
      // Neither our menu nor the webview's ("Reload", "Inspect").
      e.preventDefault();
      return;
    }
    setEntries(found);
  };
  return (
    <CM.Root modal={false}>
      <CM.Trigger asChild onContextMenu={onContextMenu}>
        {children}
      </CM.Trigger>
      <CM.Portal>
        <CM.Content className="menu" collisionPadding={8}>
          {entries.map((it, i) =>
            it === "separator" ? (
              <CM.Separator key={i} className="menu__sep" />
            ) : "heading" in it ? (
              <CM.Label key={i} className="menu__heading">
                {it.heading}
              </CM.Label>
            ) : (
              <CM.Item
                key={i}
                className={["menu__item", it.danger && "menu__item--danger"].filter(Boolean).join(" ")}
                onSelect={it.onSelect}
                disabled={it.disabled}
              >
                <span className="menu__icon" aria-hidden>
                  {it.icon}
                </span>
                <span className="menu__label">{it.label}</span>
                {it.shortcut && <span className="menu__kbd">{it.shortcut}</span>}
              </CM.Item>
            ),
          )}
        </CM.Content>
      </CM.Portal>
    </CM.Root>
  );
}
