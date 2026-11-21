import { CheckCircle2, AlertTriangle, Info, X } from "lucide-react";
import { create } from "zustand";

export interface ToastData {
  id: number;
  title: string;
  description?: string;
  tone?: "info" | "success" | "error";
  action?: { label: string; onClick: () => void };
  /** ms; 0 = sticky */
  duration?: number;
}

interface ToastStore {
  toasts: ToastData[];
  push: (t: Omit<ToastData, "id">) => number;
  dismiss: (id: number) => void;
}

let nextId = 1;
export const useToasts = create<ToastStore>((set, get) => ({
  toasts: [],
  push: (t) => {
    const id = nextId++;
    set({ toasts: [...get().toasts.slice(-2), { ...t, id }] });
    const duration = t.duration ?? (t.action ? 8000 : 4500);
    if (duration) setTimeout(() => get().dismiss(id), duration);
    return id;
  },
  dismiss: (id) => set({ toasts: get().toasts.filter((t) => t.id !== id) }),
}));

/** Error toasts this returns true for are not shown (something else in the UI answers them). */
let quiet: (t: Omit<ToastData, "id">) => boolean = () => false;

/** Set the filter for error toasts that another part of the UI already handles. */
export function setQuietErrors(filter: (t: Omit<ToastData, "id">) => boolean) {
  quiet = filter;
}

export const toast = (t: Omit<ToastData, "id">) => (t.tone === "error" && quiet(t) ? 0 : useToasts.getState().push(t));

const ICONS = { info: Info, success: CheckCircle2, error: AlertTriangle };

export function ToastViewport() {
  const { toasts, dismiss } = useToasts();
  return (
    <div className="toasts" role="region" aria-label="Notifications" aria-live="polite">
      {toasts.map((t) => {
        const Icon = ICONS[t.tone ?? "info"];
        return (
          <div key={t.id} className={`toast toast--${t.tone ?? "info"}`} role={t.tone === "error" ? "alert" : "status"}>
            <Icon size={18} className="toast__icon" aria-hidden />
            <div className="toast__body">
              <p className="toast__title">{t.title}</p>
              {t.description && <p className="toast__desc">{t.description}</p>}
            </div>
            {t.action && (
              <button
                type="button"
                className="btn btn--ghost btn--sm toast__action"
                onClick={() => {
                  t.action!.onClick();
                  dismiss(t.id);
                }}
              >
                {t.action.label}
              </button>
            )}
            <button type="button" className="icon-btn icon-btn--sm icon-btn--ghost" aria-label="Dismiss" onClick={() => dismiss(t.id)}>
              <X size={14} />
            </button>
          </div>
        );
      })}
    </div>
  );
}
