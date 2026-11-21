import * as RT from "@radix-ui/react-tooltip";
import { useRef, useState, type ReactElement, type ReactNode, type ElementType } from "react";

export const TooltipProvider = ({ children }: { children: ReactNode }) => (
  <RT.Provider delayDuration={500} skipDelayDuration={200}>
    {children}
  </RT.Provider>
);

export function Tooltip({
  content,
  shortcut,
  side = "bottom",
  children,
  open,
  onOpenChange,
}: {
  content: ReactNode;
  shortcut?: string;
  side?: "top" | "bottom" | "left" | "right";
  children: ReactElement;
  open?: boolean;
  onOpenChange?: (o: boolean) => void;
}) {
  if (!content) return children;
  return (
    <RT.Root open={open} onOpenChange={onOpenChange}>
      <RT.Trigger asChild>{children}</RT.Trigger>
      <RT.Portal>
        <RT.Content className="tooltip" side={side} sideOffset={6} collisionPadding={8}>
          {content}
          {shortcut && <span className="tooltip__kbd">{shortcut}</span>}
        </RT.Content>
      </RT.Portal>
    </RT.Root>
  );
}

/** Single-line text that truncates with an ellipsis and shows the full text in a tooltip only when cut off. */
export function Truncate({
  children,
  as: Tag = "span",
  className,
  side = "top",
}: {
  children: string;
  as?: ElementType;
  className?: string;
  side?: "top" | "bottom" | "left" | "right";
}) {
  const ref = useRef<HTMLElement>(null);
  const [open, setOpen] = useState(false);
  return (
    <RT.Root
      open={open}
      onOpenChange={(o) => {
        const el = ref.current;
        setOpen(o && !!el && el.scrollWidth > el.clientWidth + 1);
      }}
    >
      <RT.Trigger asChild>
        <Tag ref={ref} className={["truncate", className].filter(Boolean).join(" ")}>
          {children}
        </Tag>
      </RT.Trigger>
      <RT.Portal>
        <RT.Content className="tooltip tooltip--wrap" side={side} sideOffset={6} collisionPadding={8}>
          {children}
        </RT.Content>
      </RT.Portal>
    </RT.Root>
  );
}
