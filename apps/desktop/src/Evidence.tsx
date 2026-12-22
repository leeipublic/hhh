import { t as localize } from "./i18n.js";
import { useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import type { Frame } from "./story";
export function Evidence({ id, items }: { id: string; items: Frame[] }) {
  const [target, select] = useState(0),
    [busy, wait] = useState(false),
    [message, set] = useState("");
  const scene = items.find((s) => s.id === target) ?? items.at(-1);
  const call = <T,>(op: string, extra: object = {}) =>
    invoke<T>("scene_action", { id, input: { op, ...extra } });
  async function verify() {
    wait(true);
    try {
      await call("verify");
      set(localize("evidence.verifiedLinksBetweenTheRemainingScenesAnd"));
    } catch {
      set(localize("evidence.couldNotVerifyRecordsCheckForMissing"));
    } finally {
      wait(false);
    }
  }
  async function fileCheck(file: File, save: boolean) {
    if (!scene) return;
    wait(true);
    try {
      if (file.size > 128 * 1024 * 1024) {
        set(localize("evidence.onlyFilesUpTo128MBCan"));
        return;
      }
      const hash = await crypto.subtle.digest(
        "SHA-256",
        await file.arrayBuffer(),
      );
      const digest = Array.from(new Uint8Array(hash), (n) =>
        n.toString(16).padStart(2, "0"),
      ).join("");
      const same = await call<boolean>(save ? "deliver" : "match", {
        scene: scene.id,
        digest,
      });
      set(
        save
          ? localize("evidence.linkedTheDeliveryFileFingerprintToThis")
          : same
            ? localize("evidence.matchesTheRecordedDeliveryFile")
            : localize("evidence.doesNotMatchTheRecordedDeliveryFile"),
      );
    } catch {
      set(localize("evidence.checkTheDeliveryFileLinkedToThis"));
    } finally {
      wait(false);
    }
  }
  return (
    <details>
      <summary>{localize("evidence.reviewEvidence")}</summary>
      <fieldset disabled={busy}>
        <p>{localize("evidence.checksLinksBetweenFilesAndScenesCannot")}</p>
        <button onClick={() => verify()}>
          {localize("evidence.verifyLocalRecords")}
        </button>
        {scene && (
          <>
            <label>
              {localize("evidence.sceneLinkedToDelivery")}
              <select
                value={scene.id}
                onChange={(e) => {
                  select(Number(e.target.value));
                  set("");
                }}
              >
                {items.map((s) => (
                  <option key={s.id} value={s.id}>
                    {s.date} {localize("evidence.scene")} {s.id}{" "}
                    {s.version
                      ? localize("evidence.version") + s.version
                      : localize("evidence.attachedManually")}
                  </option>
                ))}
              </select>
            </label>
            <p>
              {localize("evidence.filesAreComparedLocallyTheCreatorDescribes")}
            </p>
            {[true, false].map((save) => (
              <label key={String(save)}>
                {save
                  ? localize("evidence.setOrReplaceDeliveryFile")
                  : localize("evidence.compareReceivedFile")}
                <input
                  type="file"
                  onChange={(e) => {
                    const file = e.target.files?.[0];
                    e.target.value = "";
                    if (file) void fileCheck(file, save);
                  }}
                />
              </label>
            ))}
          </>
        )}
        <p role="status">{message}</p>
      </fieldset>
    </details>
  );
}
