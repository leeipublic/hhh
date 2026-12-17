import type { Status } from "./log.js";
export function decideStart(
  status: Pick<Status, "available" | "mode"> | undefined,
): "wait" | "filesOnly" | "ask" | "include" {
  if (!status) return "wait";
  if (!status.available || status.mode === "never") return "filesOnly";
  return status.mode === "always" ? "include" : "ask";
}
