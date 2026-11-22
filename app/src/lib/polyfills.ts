// The app runs in the system's web view. On macOS that is the installed Safari's engine, and
// Archivist supports macOS 11, whose last Safari is 16.x. The build turns new syntax into old
// (vite.config.ts targets Safari 15); the few newer built-ins the app and the EPUB reader
// (foliate-js) call are added here when missing (F12). Loaded before anything else.

type Grouper<T, K> = (item: T, index: number) => K;

function groupInto<T, K>(items: Iterable<T>, key: Grouper<T, K>, add: (k: K, item: T) => void) {
  let i = 0;
  for (const item of items) add(key(item, i++), item);
}

/** Install the missing built-ins on `global` (the window; a stand-in in tests). */
export function installPolyfills(global: typeof globalThis = globalThis) {
  const O = global.Object as ObjectConstructor & { groupBy?: unknown };
  if (typeof O.groupBy !== "function") {
    Object.defineProperty(O, "groupBy", {
      configurable: true,
      writable: true,
      value<T, K extends PropertyKey>(items: Iterable<T>, key: Grouper<T, K>) {
        const out = Object.create(null) as Record<PropertyKey, T[]>;
        groupInto(items, key, (k, item) => (out[k] ??= []).push(item));
        return out;
      },
    });
  }
  const M = global.Map as MapConstructor & { groupBy?: unknown };
  if (typeof M.groupBy !== "function") {
    Object.defineProperty(M, "groupBy", {
      configurable: true,
      writable: true,
      value<T, K>(items: Iterable<T>, key: Grouper<T, K>) {
        const out = new Map<K, T[]>();
        groupInto(items, key, (k, item) => {
          const list = out.get(k);
          if (list) list.push(item);
          else out.set(k, [item]);
        });
        return out;
      },
    });
  }
  const at = function <T>(this: ArrayLike<T>, index: number): T | undefined {
    const n = Math.trunc(index) || 0;
    const i = n < 0 ? this.length + n : n;
    return i < 0 || i >= this.length ? undefined : this[i];
  };
  for (const proto of [global.Array.prototype, global.String.prototype] as object[]) {
    if (typeof (proto as { at?: unknown }).at !== "function") {
      Object.defineProperty(proto, "at", { configurable: true, writable: true, value: at });
    }
  }
  const A = global.Array.prototype as unknown as Record<string, unknown>;
  if (typeof A.findLastIndex !== "function") {
    Object.defineProperty(A, "findLastIndex", {
      configurable: true,
      writable: true,
      value<T>(this: T[], pred: (item: T, index: number, list: T[]) => unknown) {
        for (let i = this.length - 1; i >= 0; i--) if (pred(this[i], i, this)) return i;
        return -1;
      },
    });
  }
  if (typeof A.findLast !== "function") {
    Object.defineProperty(A, "findLast", {
      configurable: true,
      writable: true,
      value<T>(this: T[], pred: (item: T, index: number, list: T[]) => unknown) {
        for (let i = this.length - 1; i >= 0; i--) if (pred(this[i], i, this)) return this[i];
        return undefined;
      },
    });
  }
}

installPolyfills();
