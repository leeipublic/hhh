// Input a person typed and has not saved yet, such as a story draft. Screens
// report it here so a part of another edition can ask before it does
// something that would lose it, and can hold off new edits for a moment.
// This edition only reports; nothing asks and nothing holds edits off.
import { useEffect, useSyncExternalStore } from "react";

const sources = new Set<() => boolean>();
let frozen = false;
const listeners = new Set<() => void>();

/** Adds a source of unsaved input; returns its removal. */
export function trackEdits(unsaved: () => boolean): () => void {
  sources.add(unsaved);
  return () => void sources.delete(unsaved);
}
/** Reports unsaved input while `unsaved` holds. */
export function useUnsavedEdit(unsaved: boolean) {
  useEffect(() => (unsaved ? trackEdits(() => true) : undefined), [unsaved]);
}
/** How many screens hold unsaved input now. */
export function hasUnsavedEdits(): { count: number } {
  let count = 0;
  for (const unsaved of sources) if (unsaved()) count++;
  return { count };
}
/** Holds off new edits in the work area until called with `false`. */
export function freezeEdits(on: boolean) {
  if (frozen === on) return;
  frozen = on;
  for (const listener of listeners) listener();
}
const subscribe = (listener: () => void) => {
  listeners.add(listener);
  return () => void listeners.delete(listener);
};
/** Whether new edits are held off; never in this edition. */
export const useEditsFrozen = () =>
  useSyncExternalStore(
    subscribe,
    () => frozen,
    () => frozen,
  );
