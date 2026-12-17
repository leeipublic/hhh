import { Ajv2020 } from "ajv/dist/2020.js";
import schema from "../../../contracts/work-session.schema.json" with { type: "json" };
import { parse } from "./raw.js";
export type WorkSessionV1 = {
  schema: "work-session/1";
  title?: string;
  records: string[];
  basis?: number[];
  apps: string[];
  workMs: number;
  restMs?: number;
  parts?: ["work" | "auto" | "manual" | "gap", number][];
};
const check = new Ajv2020({
  strict: true,
  ownProperties: true,
}).compile<WorkSessionV1>(schema);
export function validateWorkSession(bytes: Uint8Array): WorkSessionV1 {
  if (bytes.byteLength > 65536) throw Error("size");
  const s = parse(
    new TextDecoder("utf-8", { fatal: true, ignoreBOM: true }).decode(bytes),
  );
  if (!check(s) || s.title?.trim() !== s.title) throw Error("invalid");
  // Each value is an index into this approval, never a local record ID.
  if (s.basis) {
    const refs = s.basis;
    if (refs.length !== s.records.length) throw Error("basis");
    // A prior walk already verified its entire chain, so visit each edge once.
    const visited = new Uint16Array(refs.length);
    for (let i = 0; i < refs.length; i++) {
      const walk = i + 1;
      for (let j = i; j !== -1; j = refs[j]) {
        if (j >= refs.length || visited[j] === walk) throw Error("basis");
        if (visited[j]) break;
        visited[j] = walk;
      }
    }
  }
  if (s.parts) {
    let work = 0,
      rest = 0,
      total = 0;
    for (const [kind, n] of s.parts) {
      total += n;
      if (kind === "work") work += n;
      else if (kind !== "gap") rest += n;
    }
    if (total > 31536000000 || work !== s.workMs || rest !== s.restMs)
      throw Error("totals");
  }
  if (s.workMs + (s.restMs ?? 0) > 31536000000) throw Error("totals");
  return s;
}
