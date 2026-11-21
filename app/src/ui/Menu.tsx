import * as DM from "@radix-ui/react-dropdown-menu";
import type { ReactElement, ReactNode } from "react";

export interface MenuItem {
  label: string;
  icon?: ReactNode;
  shortcut?: string;
  onSelect: () => void;
  danger?: boolean;
  disabled?: boolean;
}

export type MenuEntry = MenuItem | "separator" | { heading: string };

export function DropdownMenu({
  trigger,
  items,
  align = "end",
  children,
}: {
  trigger: ReactElement;
  items?: MenuEntry[];
  align?: "start" | "center" | "end";
  children?: ReactNode;
}) {
  return (
    <DM.Root modal={false}>
      <DM.Trigger asChild>{trigger}</DM.Trigger>
      <DM.Portal>
        <DM.Content className="menu" align={align} sideOffset={6} collisionPadding={8}>
          {items?.map((it, i) =>
            it === "separator" ? (
              <DM.Separator key={i} className="menu__sep" />
            ) : "heading" in it ? (
              <DM.Label key={i} className="menu__heading">
                {it.heading}
              </DM.Label>
            ) : (
              <DM.Item
                key={i}
                className={["menu__item", it.danger && "menu__item--danger"].filter(Boolean).join(" ")}
                onSelect={it.onSelect}
                disabled={it.disabled}
              >
                <span className="menu__icon" aria-hidden>{it.icon}</span>
                <span className="menu__label">{it.label}</span>
                {it.shortcut && <span className="menu__kbd">{it.shortcut}</span>}
              </DM.Item>
            ),
          )}
          {children}
        </DM.Content>
      </DM.Portal>
    </DM.Root>
  );
}
