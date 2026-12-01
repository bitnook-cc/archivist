import { createContext, useContext, useRef } from "react";

/**
 * Whether the reader tab around a component is the one shown. Tabs not shown stay mounted (their
 * book open, their place kept) but must not react to the keyboard.
 */
export const ReaderActive = createContext(true);

/** A ref that always holds whether this reader tab is shown, for window listeners. */
export function useActiveRef() {
  const active = useContext(ReaderActive);
  const ref = useRef(active);
  ref.current = active;
  return ref;
}
