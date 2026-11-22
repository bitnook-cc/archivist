import * as RD from "@radix-ui/react-dialog";
import { X } from "lucide-react";
import type { ReactNode } from "react";

export interface DialogProps {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  title: ReactNode;
  description?: ReactNode;
  /** sm 420 · md 560 · lg 760 · xl 960 */
  size?: "sm" | "md" | "lg" | "xl";
  children: ReactNode;
  footer?: ReactNode;
  /** Prevent closing via overlay click / Escape (e.g. while work is running). */
  locked?: boolean;
  hideClose?: boolean;
  className?: string;
  /** Extra content placed in the header row, right of the title. */
  headerExtra?: ReactNode;
  /** A small picture left of the title (e.g. the app logo). */
  icon?: ReactNode;
}

/** Modal sheet. Header with title + close, scrollable body, optional sticky footer. */
/**
 * Whether Escape belongs to the focused field rather than the sheet: a text field with something
 * in it (Escape clears or cancels it), or anything marked `data-esc-local`.
 */
export function escapeStaysInField(el: Element | null): boolean {
  if (!el) return false;
  if (el.closest("[data-esc-local]")) return true;
  if (el instanceof HTMLTextAreaElement) return el.value !== "";
  if (el instanceof HTMLInputElement) return !["checkbox", "radio", "button", "submit", "range", "color", "file"].includes(el.type) && el.value !== "";
  return false;
}

export function Dialog({ open, onOpenChange, title, description, size = "md", children, footer, locked, hideClose, className, headerExtra, icon }: DialogProps) {
  return (
    <RD.Root open={open} onOpenChange={(o) => (!locked || o) && onOpenChange(o)}>
      <RD.Portal>
        <RD.Overlay className="dialog__overlay" />
        <RD.Content
          className={["dialog", `dialog--${size}`, className].filter(Boolean).join(" ")}
          onOpenAutoFocus={(e) => {
            // Never start on the close button: prefer a [data-autofocus] target, an element React
            // already focused (autoFocus), or else the sheet itself.
            const el = e.currentTarget as HTMLElement;
            e.preventDefault();
            if (el.contains(document.activeElement) && document.activeElement !== el) return;
            const target = el.querySelector<HTMLElement>("[data-autofocus]");
            (target ?? el).focus({ preventScroll: true });
          }}
          onEscapeKeyDown={(e) => {
            // Radix hears Escape first (document, capture), so a field's own Escape (clear the
            // search, cancel a rename) would also close the whole sheet (F15).
            if (locked || escapeStaysInField(document.activeElement)) e.preventDefault();
          }}
          onPointerDownOutside={(e) => locked && e.preventDefault()}
        >
          <header className="dialog__header">
            {icon && <span className="dialog__icon" aria-hidden>{icon}</span>}
            <div className="dialog__titles">
              <RD.Title className="dialog__title">{title}</RD.Title>
              {description ? (
                <RD.Description className="dialog__desc">{description}</RD.Description>
              ) : (
                <RD.Description className="sr-only">{typeof title === "string" ? title : "Dialog"}</RD.Description>
              )}
            </div>
            {headerExtra}
            {!hideClose && !locked && (
              <RD.Close className="icon-btn icon-btn--md icon-btn--ghost dialog__close" aria-label="Close">
                <X size={16} />
              </RD.Close>
            )}
          </header>
          <div className="dialog__body">{children}</div>
          {footer && <footer className="dialog__footer">{footer}</footer>}
        </RD.Content>
      </RD.Portal>
    </RD.Root>
  );
}

export const DialogClose = RD.Close;
