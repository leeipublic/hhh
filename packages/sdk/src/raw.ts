import { visit } from "jsonc-parser";
// Check raw tokens before JSON.parse can collapse repeated names or round a number.
export function parse(raw: string): unknown {
  const objects: Set<string>[] = [];
  let depth = 0;
  function invalid(): never {
    throw Error("invalid");
  }
  function enter() {
    if (++depth > 12) invalid();
  }
  visit(
    raw,
    {
      onObjectBegin() {
        enter();
        objects.push(new Set());
      },
      onObjectProperty(name) {
        const seen = objects.at(-1)!;
        if (seen.has(name)) invalid();
        seen.add(name);
      },
      onObjectEnd() {
        objects.pop();
        depth--;
      },
      onArrayBegin: enter,
      onArrayEnd() {
        depth--;
      },
      onLiteralValue(value, offset, length) {
        if (
          typeof value === "number" &&
          !/^-?(0|[1-9][0-9]*)$/.test(raw.slice(offset, offset + length))
        )
          invalid();
        if (
          typeof value === "string" &&
          (/[\uD800-\uDFFF]/u.test(value) || value.includes("\0"))
        )
          invalid();
      },
      onError: invalid,
    },
    { disallowComments: true, allowTrailingComma: false },
  );
  return JSON.parse(raw);
}
