import { Search, X, ChevronDown } from "lucide-react";
import {
  forwardRef,
  useId,
  useRef,
  type InputHTMLAttributes,
  type KeyboardEvent,
  type ReactNode,
  type SelectHTMLAttributes,
} from "react";

interface FieldWrapProps {
  label?: string;
  hint?: ReactNode;
  error?: string;
  id: string;
  children: ReactNode;
  className?: string;
}

function FieldWrap({ label, hint, error, id, children, className }: FieldWrapProps) {
  return (
    <div className={["field", className].filter(Boolean).join(" ")}>
      {label && (
        <label className="field__label" htmlFor={id}>
          {label}
        </label>
      )}
      {children}
      {error ? (
        <p className="field__error" id={`${id}-msg`}>
          {error}
        </p>
      ) : hint ? (
        <p className="field__hint" id={`${id}-msg`}>
          {hint}
        </p>
      ) : null}
    </div>
  );
}

export interface TextFieldProps extends InputHTMLAttributes<HTMLInputElement> {
  label?: string;
  hint?: ReactNode;
  error?: string;
  icon?: ReactNode;
  mono?: boolean;
  wrapClassName?: string;
}

export const TextField = forwardRef<HTMLInputElement, TextFieldProps>(function TextField(
  { label, hint, error, icon, mono, wrapClassName, id: idProp, className, ...rest },
  ref,
) {
  const autoId = useId();
  const id = idProp ?? autoId;
  return (
    <FieldWrap label={label} hint={hint} error={error} id={id} className={wrapClassName}>
      <div className={["input", icon && "input--icon", error && "is-invalid", mono && "input--mono", className].filter(Boolean).join(" ")}>
        {icon && <span className="input__icon" aria-hidden>{icon}</span>}
        <input
          ref={ref}
          id={id}
          aria-invalid={!!error || undefined}
          aria-describedby={hint || error ? `${id}-msg` : undefined}
          spellCheck={false}
          {...rest}
        />
      </div>
    </FieldWrap>
  );
});

export interface SearchFieldProps extends Omit<InputHTMLAttributes<HTMLInputElement>, "onChange" | "value"> {
  value: string;
  onChange: (v: string) => void;
  shortcut?: string;
}

export const SearchField = forwardRef<HTMLInputElement, SearchFieldProps>(function SearchField(
  { value, onChange, shortcut, placeholder = "Search", className, onKeyDown, ...rest },
  ref,
) {
  const local = useRef<HTMLInputElement | null>(null);
  return (
    <div className={["input", "input--icon", "search", className].filter(Boolean).join(" ")}>
      <span className="input__icon" aria-hidden>
        <Search size={15} />
      </span>
      <input
        ref={(el) => {
          local.current = el;
          if (typeof ref === "function") ref(el);
          else if (ref) ref.current = el;
        }}
        type="search"
        role="searchbox"
        aria-label={placeholder}
        placeholder={placeholder}
        value={value}
        spellCheck={false}
        onChange={(e) => onChange(e.target.value)}
        onKeyDown={(e: KeyboardEvent<HTMLInputElement>) => {
          if (e.key === "Escape") {
            if (value) {
              e.stopPropagation();
              onChange("");
            } else local.current?.blur();
          }
          onKeyDown?.(e);
        }}
        {...rest}
      />
      {value ? (
        <button type="button" className="search__clear" aria-label="Clear search" onClick={() => { onChange(""); local.current?.focus(); }}>
          <X size={13} />
        </button>
      ) : (
        shortcut && <kbd className="search__kbd" aria-hidden>{shortcut}</kbd>
      )}
    </div>
  );
});

export interface SelectProps extends SelectHTMLAttributes<HTMLSelectElement> {
  label?: string;
  hint?: ReactNode;
  options: { value: string; label: string }[];
}

export function Select({ label, hint, options, id: idProp, className, ...rest }: SelectProps) {
  const autoId = useId();
  const id = idProp ?? autoId;
  return (
    <FieldWrap label={label} hint={hint} id={id}>
      <div className={["select", className].filter(Boolean).join(" ")}>
        <select id={id} {...rest}>
          {options.map((o) => (
            <option key={o.value} value={o.value}>
              {o.label}
            </option>
          ))}
        </select>
        <ChevronDown size={14} className="select__chevron" aria-hidden />
      </div>
    </FieldWrap>
  );
}

export function Switch({ checked, onChange, label, id }: { checked: boolean; onChange: (v: boolean) => void; label: string; id?: string }) {
  return (
    <button
      type="button"
      role="switch"
      id={id}
      aria-checked={checked}
      aria-label={label}
      className={["switch", checked && "is-on"].filter(Boolean).join(" ")}
      onClick={() => onChange(!checked)}
    >
      <span className="switch__thumb" />
    </button>
  );
}

export interface SegmentedOption<T extends string> {
  value: T;
  label: string;
  icon?: ReactNode;
  /** Hide the text label, show icon only (label stays accessible). */
  iconOnly?: boolean;
}

export function Segmented<T extends string>({
  value,
  onChange,
  options,
  label,
  size = "md",
}: {
  value: T;
  onChange: (v: T) => void;
  options: SegmentedOption<T>[];
  label: string;
  size?: "sm" | "md";
}) {
  const refs = useRef<(HTMLButtonElement | null)[]>([]);
  const onKey = (e: KeyboardEvent, i: number) => {
    const d = e.key === "ArrowRight" ? 1 : e.key === "ArrowLeft" ? -1 : 0;
    if (!d) return;
    e.preventDefault();
    const n = (i + d + options.length) % options.length;
    onChange(options[n].value);
    refs.current[n]?.focus();
  };
  return (
    <div className={`segmented segmented--${size}`} role="radiogroup" aria-label={label}>
      {options.map((o, i) => (
        <button
          key={o.value}
          ref={(el) => {
            refs.current[i] = el;
          }}
          type="button"
          role="radio"
          aria-checked={o.value === value}
          aria-label={o.iconOnly ? o.label : undefined}
          title={o.iconOnly ? o.label : undefined}
          tabIndex={o.value === value ? 0 : -1}
          className={["segmented__item", o.value === value && "is-active"].filter(Boolean).join(" ")}
          onClick={() => onChange(o.value)}
          onKeyDown={(e) => onKey(e, i)}
        >
          {o.icon}
          {!o.iconOnly && <span>{o.label}</span>}
        </button>
      ))}
    </div>
  );
}
