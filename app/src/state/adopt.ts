// An interrupted organize that another computer (or an older version) started is only finished or
// put back here after the user said so: the shell answers "This organize was started on <host>.
// Finish it here?", the app asks, and on yes takes it over (`journal_adopt`) and tries again.
import { create } from "zustand";
import { api } from "../api";

/** The start of the shell's question (`organize::FOREIGN_PREFIX`). */
export const FOREIGN_PREFIX = "This organize was started on ";
/** The answer when the user chose not to take it over (quiet: nothing to report). */
export const NOT_ADOPTED = "You chose not to finish it on this computer.";

const text = (e: unknown) => String(e).replace(/^Error: /, "");
export const isForeign = (e: unknown) => text(e).startsWith(FOREIGN_PREFIX);
export const isNotAdopted = (e: unknown) => String(e).includes(NOT_ADOPTED);

interface AdoptStore {
  /** The question on screen, and how to answer it. */
  ask: { question: string; answer: (yes: boolean) => void } | null;
}

export const useAdopt = create<AdoptStore>(() => ({ ask: null }));

/** Ask the question; resolves with the user's answer. */
function confirmAdopt(question: string): Promise<boolean> {
  return new Promise((resolve) => {
    useAdopt.setState({
      ask: {
        question,
        answer: (yes) => {
          useAdopt.setState({ ask: null });
          resolve(yes);
        },
      },
    });
  });
}

/**
 * Run `call` (finish or put back journal `id`); if the run was started elsewhere, ask first,
 * take it over on yes and run `call` again. On no, fails with the quiet `NOT_ADOPTED`.
 */
export async function adoptingIfNeeded<T>(id: string, call: () => Promise<T>): Promise<T> {
  try {
    return await call();
  } catch (e) {
    if (!isForeign(e)) throw e;
    if (!(await confirmAdopt(text(e)))) throw new Error(NOT_ADOPTED);
    await api.journalAdopt(id);
    return call();
  }
}
