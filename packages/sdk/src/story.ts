import schema from "../../../contracts/story.schema.json" with { type: "json" };
import { Ajv2020 } from "ajv/dist/2020.js";
export type Story = {
  format: "hhh.story.1";
  revision: number;
  audience: "public" | "review";
  viewer: string;
  expires: string;
  url: string;
  profile: string;
  bio: string;
  feature: boolean;
  cover: number;
  pair: number[];
  frames: {
    image: string;
    source: "observed" | "rescan" | "attached";
    date: string;
    note: string;
  }[];
};
const validate = new Ajv2020({ ownProperties: true }).compile<Story>(schema);
export function isStory(input: unknown): input is Story {
  if (!validate(input)) return false;
  if (
    input.audience === "public"
      ? input.viewer !== "" || input.expires !== ""
      : !/^s_[0-9a-f-]{36}$/.test(input.viewer) ||
        !Number.isFinite(Date.parse(input.expires)) ||
        input.feature
  )
    return false;
  for (const link of [input.url, input.profile]) {
    if (!link) continue;
    try {
      const url = new URL(link);
      if (url.protocol !== "https:" || url.username || url.password)
        return false;
    } catch {
      return false;
    }
  }
  return (
    input.pair.length !== 1 &&
    [input.cover, ...input.pair].every((i) => i < input.frames.length)
  );
}
