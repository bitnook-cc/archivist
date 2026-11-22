// The library opening the screen shows (`LibraryInfo.session`, S13). Every call to the shell names
// it, so a change meant for a library that was replaced meanwhile is refused instead of landing
// on the new one; events carry it, so another opening's events are ignored.

let current: number | null = null;

/** The session of the library on screen, or null when none is open. */
export function currentSession(): number | null {
  return current;
}

export function setSession(session: number | null | undefined) {
  current = session ?? null;
}

/** Whether an event (which may name a session) belongs to the library on screen. */
export function isCurrent(event: { session?: number | null }): boolean {
  return event.session == null || current == null || event.session === current;
}
