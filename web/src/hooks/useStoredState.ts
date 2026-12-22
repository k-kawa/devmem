import { useEffect, useState } from "react";

/**
 * useState that remembers its value in localStorage (a per-viewer convenience:
 * last tab, filters). Storage failures are ignored.
 */
export function useStoredState<T>(key: string, initial: T): [T, (v: T | ((prev: T) => T)) => void] {
  const [value, setValue] = useState<T>(() => {
    try {
      const raw = localStorage.getItem(key);
      if (!raw) return initial;
      const parsed: unknown = JSON.parse(raw);
      // Objects are merged so fields added later get their defaults.
      if (typeof initial === "object" && initial !== null && typeof parsed === "object" && parsed !== null) {
        return { ...initial, ...parsed } as T;
      }
      return typeof parsed === typeof initial ? (parsed as T) : initial;
    } catch {
      return initial;
    }
  });
  useEffect(() => {
    try {
      localStorage.setItem(key, JSON.stringify(value));
    } catch {
      // private mode / blocked storage
    }
  }, [key, value]);
  return [value, setValue];
}
