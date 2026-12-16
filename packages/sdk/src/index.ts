import { Ajv2020 } from "ajv/dist/2020.js";
import { default as formatsPlugin } from "ajv-formats";
import { parse } from "./raw.js";
export * from "./appSession.js";
import recordSchema from "../../../contracts/record.schema.json" with { type: "json" };
import publicationSchema from "../../../contracts/publication.schema.json" with { type: "json" };
import formats from "../../../contracts/formats.json" with { type: "json" };

const ajv = new Ajv2020({
  strictTypes: false,
  strictRequired: false,
  removeAdditional: false,
  coerceTypes: false,
  useDefaults: false,
  ownProperties: true,
});
const addFormats =
  "default" in formatsPlugin ? formatsPlugin.default : formatsPlugin;
addFormats(ajv);
export interface ValidatedRecord {
  schema_version: "1.0";
  analyzer: { id: string; version: string };
  observed_at?: string;
  analyzed_at?: string;
  delivered_file_sha256?: string;
  observation: {
    source: "local_snapshot" | "historical_import" | "rescan";
    format: keyof typeof formats;
    state: "baseline" | "changed" | "standalone";
    limits: string[];
    date?: string;
    date_source?:
      | "observed"
      | "document_modified"
      | "filesystem"
      | "creator_assigned";
    metrics?: Record<string, number>;
    changes?: Record<string, number | boolean>;
    revision_marks?: { insertions?: number; deletions?: number };
  };
}
export interface Publication {
  record: ValidatedRecord;
  presentation?: Partial<
    Record<
      "work_label" | "note" | "scope" | "reuse_terms" | "series_id",
      string
    >
  >;
}
export type ContractError =
  | { status: 422; code: "invalid" | "unsupported" }
  | { status: 413; code: "too_large" };
type Result<T> = { status: 200; value: T } | ContractError;
ajv.addSchema(recordSchema);
const checkPublication = ajv.compile<Publication>(publicationSchema);
const segmenter = new Intl.Segmenter("und", { granularity: "grapheme" });
const maxBytes = 128 * 1024;
export function getCapabilities() {
  return {
    revision: 1,
    mock: true,
    schemas: { "1.0": { status: "accepted", sunset: null } },
    formats: structuredClone(formats),
    max_bytes: maxBytes,
  };
}
export type Capabilities = ReturnType<typeof getCapabilities>;

// Reconstruct plain JSON without invoking getters or user-provided serializers.
function copyJson(value: unknown, depth = 0): unknown {
  if (depth > 12) throw Error();
  if (
    value === null ||
    typeof value === "string" ||
    typeof value === "boolean" ||
    (typeof value === "number" && Number.isSafeInteger(value))
  )
    return value;
  if (typeof value !== "object") throw Error();
  const array = Array.isArray(value);
  const prototype = Object.getPrototypeOf(value);
  if (
    array
      ? prototype !== Array.prototype
      : prototype !== Object.prototype && prototype !== null
  )
    throw Error();
  const result: Record<string, unknown> = Object.create(null);
  for (const name of Reflect.ownKeys(value)) {
    if (array && name === "length") continue;
    if (typeof name !== "string" || (array && !/^(0|[1-9][0-9]*)$/.test(name)))
      throw Error();
    const descriptor = Object.getOwnPropertyDescriptor(value, name)!;
    if (!descriptor.enumerable || !("value" in descriptor)) throw Error();
    result[name] = copyJson(descriptor.value, depth + 1);
  }
  if (array && Object.keys(result).length !== value.length) throw Error();
  return array ? Object.values(result) : result;
}
function validate(input: unknown, publication: boolean): Result<Publication> {
  const invalid = { status: 422, code: "invalid" } as const;
  try {
    const raw =
      typeof input === "string" ? input : JSON.stringify(copyJson(input));
    if (new TextEncoder().encode(raw).length > maxBytes)
      return { status: 413, code: "too_large" };
    const data = parse(raw);
    const body = publication ? data : { record: data };
    if (!checkPublication(body)) {
      const candidate = (body as Partial<Publication> | null)?.record;
      const version = candidate?.schema_version;
      const extension = candidate?.observation?.format;
      if (
        typeof extension === "string" &&
        /^[a-z0-9]{1,16}$/.test(extension) &&
        !Object.hasOwn(formats, extension) &&
        candidate?.analyzer?.id === "hhh." + extension
      )
        return { status: 422, code: "unsupported" };
      if (
        typeof version === "string" &&
        /^[0-9]+[.][0-9]+$/.test(version) &&
        version !== "1.0"
      )
        return { status: 422, code: "unsupported" };
      return invalid;
    }
    const { record, presentation } = body;
    const date = record.observation.date;
    if (
      date &&
      record.analyzed_at &&
      date > record.analyzed_at.slice(0, date.length)
    )
      return invalid;
    for (const [key, text] of Object.entries(presentation ?? {})) {
      let left = key === "work_label" ? 80 : 4000;
      for (const _ of segmenter.segment(text)) if (--left < 0) return invalid;
    }
    return { status: 200, value: body };
  } catch {
    return invalid;
  }
}
export function validatePublication(input: unknown): Result<Publication> {
  return validate(input, true);
}
export function validateRecord(input: unknown): Result<ValidatedRecord> {
  const result = validate(input, false);
  return result.status === 200
    ? { status: 200, value: result.value.record }
    : result;
}
export { isStory, type Story } from "./story.js";
export * from "./workSession.js";
