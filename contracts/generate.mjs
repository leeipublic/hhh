import { writeFileSync, readFileSync } from "node:fs";
import formats from "./formats.json" with { type: "json" };

const object = (properties, required = []) => ({
  type: "object",
  additionalProperties: false,
  properties,
  required,
});
const ref = (name) => ({ $ref: "#/$defs/" + name });
const keys = (...required) => ({ required });
const match = (key, value) => ({
  properties: { [key]: { const: value } },
  required: [key],
});
const measured = (fields) =>
  fields
    ? {
        ...object(
          Object.fromEntries(
            Object.entries(fields).map(([name, type]) => [name, ref(type)]),
          ),
        ),
        minProperties: 1,
      }
    : false;
const compared = {
  characters: ["characters_added", "characters_removed"],
  layers: ["layers_net_change"],
  worksheets: ["worksheets_net_change"],
  slides: ["slides_net_change"],
  nodes: ["nodes_net_change"],
};
const dateTime = {
  type: "string",
  format: "date-time",
  pattern:
    "^[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}:[0-9]{2}(?:[.][0-9]+)?(?:Z|[+-][0-9]{2}:[0-9]{2})$",
};
const schema = {
  $schema: "https://json-schema.org/draft/2020-12/schema",
  $id: "https://hhh.zone/contracts/1.0/record.schema.json",
  ...object(
    {
      schema_version: { const: "1.0" },
      analyzer: object(
        {
          id: { type: "string" },
          version: { type: "string", pattern: "^[0-9]+[.][0-9]+[.][0-9]+$" },
        },
        ["id", "version"],
      ),
      observation: ref("observation"),
      observed_at: dateTime,
      analyzed_at: dateTime,
      delivered_file_sha256: { type: "string", pattern: "^[a-f0-9]{64}$" },
    },
    ["schema_version", "analyzer", "observation"],
  ),
  allOf: [
    {
      if: { properties: { observation: match("source", "local_snapshot") } },
      then: { not: keys("analyzed_at") },
      else: {
        not: keys("observed_at"),
        properties: { observation: { not: match("date_source", "observed") } },
      },
    },
    {
      if: keys("observed_at"),
      then: { properties: { observation: { not: keys("date") } } },
    },
    ...Object.keys(formats).map((format) => ({
      if: { properties: { observation: match("format", format) } },
      then: { properties: { analyzer: match("id", "hhh." + format) } },
    })),
  ],
  $defs: {
    count: { type: "integer", minimum: 0, maximum: 2147483647 },
    net: { type: "integer", minimum: -2147483647, maximum: 2147483647 },
    flag: { type: "boolean" },
    observation: {
      ...object(
        {
          source: { enum: ["local_snapshot", "historical_import", "rescan"] },
          format: { enum: Object.keys(formats) },
          state: { enum: ["baseline", "changed", "standalone"] },
          date: {
            type: "string",
            anyOf: [{ pattern: "^[0-9]{4}$" }, { format: "date" }],
          },
          date_source: {
            enum: [
              "observed",
              "document_modified",
              "filesystem",
              "creator_assigned",
            ],
          },
          limits: {
            type: "array",
            uniqueItems: true,
            items: {
              enum: [
                "baseline",
                "unordered",
                "missing_basis",
                "unsupported",
                "damaged",
                "encrypted",
                "limited",
                "unavailable",
                "local_comparison",
                "format_unconfirmed",
                "gap",
              ],
            },
          },
          metrics: true,
          changes: true,
          revision_marks: true,
        },
        ["source", "format", "state", "limits"],
      ),
      dependentRequired: { date: ["date_source"], date_source: ["date"] },
      allOf: [
        {
          if: {
            properties: {
              limits: { contains: { const: "format_unconfirmed" } },
            },
          },
          then: {
            not: {
              anyOf: ["changes", "metrics", "revision_marks"].map((field) =>
                keys(field),
              ),
            },
          },
        },
        {
          if: keys("changes"),
          then: {
            properties: {
              state: { const: "changed" },
              limits: { contains: { const: "local_comparison" } },
            },
          },
        },
        ...Object.entries(formats).map(([format, fields]) => ({
          if: match("format", format),
          then: {
            properties: {
              metrics: measured(fields.metrics),
              changes: measured(fields.changes),
              revision_marks: measured(fields.revision_marks),
            },
          },
        })),
        ...Object.entries(compared).map(([current, deltas]) => ({
          not: {
            required: ["metrics", "changes"],
            properties: {
              metrics: keys(current),
              changes: { anyOf: deltas.map((d) => keys(d)) },
            },
          },
        })),
      ],
    },
  },
};
const publication = {
  $schema: schema.$schema,
  $id: "https://hhh.zone/contracts/1.0/publication.schema.json",
  ...object(
    {
      record: { $ref: "record.schema.json" },
      presentation: object({
        work_label: {
          type: "string",
          description: "At most 80 extended graphemes",
        },
        series_id: {
          type: "string",
          format: "uuid",
          pattern: "^[0-9a-fA-F-]{36}$",
        },
        ...Object.fromEntries(
          ["note", "scope", "reuse_terms"].map((key) => [
            key,
            { type: "string", description: "At most 4000 extended graphemes" },
          ]),
        ),
      }),
    },
    ["record"],
  ),
};
for (const [name, value] of Object.entries({ record: schema, publication })) {
  const url = new URL(name + ".schema.json", import.meta.url);
  const contents = JSON.stringify(value, null, 2) + "\n";
  if (process.argv.includes("--check")) {
    if (readFileSync(url, "utf8").replaceAll("\r\n", "\n") !== contents)
      throw Error("Regenerate " + name + " schema");
  } else writeFileSync(url, contents);
}
