import { tr } from "./i18n.js";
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
      set(
        tr(
          "남아 있는 장면과 버전의 연결을 확인했습니다.",
          "Verified links between the remaining scenes and versions.",
        ),
      );
    } catch {
      set(
        tr(
          "기록을 확인할 수 없습니다. 누락되었거나 변경된 자료가 있는지 확인하세요.",
          "Could not verify records. Check for missing or changed data.",
        ),
      );
    } finally {
      wait(false);
    }
  }
  async function fileCheck(file: File, save: boolean) {
    if (!scene) return;
    wait(true);
    try {
      if (file.size > 128 * 1024 * 1024) {
        set(
          tr(
            "이 화면은 128MB 이하 파일을 비교합니다.",
            "Only files up to 128 MB can be compared here.",
          ),
        );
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
          ? tr(
              "선택한 장면에 납품 파일의 지문을 연결했습니다.",
              "Linked the delivery file fingerprint to this scene.",
            )
          : same
            ? tr(
                "기록한 납품 파일과 일치합니다.",
                "Matches the recorded delivery file.",
              )
            : tr(
                "기록한 납품 파일과 다릅니다.",
                "Does not match the recorded delivery file.",
              ),
      );
    } catch {
      set(
        tr(
          "이 장면에 연결된 납품본과 파일을 확인하세요.",
          "Check the delivery file linked to this scene.",
        ),
      );
    } finally {
      wait(false);
    }
  }
  return (
    <details>
      <summary>{tr("기록의 근거 보기", "Review evidence")}</summary>
      <fieldset disabled={busy}>
        <p>
          {tr(
            "파일과 장면의 연결을 검사합니다. 전체 이력을 다시 만든 경우나 작가의 신원, AI 사용 여부는 판단할 수 없습니다.",
            "Checks links between files and scenes. Cannot detect a fully rebuilt history, identify the creator or determine AI use.",
          )}
        </p>
        <button onClick={() => verify()}>
          {tr("기기 기록 검사", "Verify local records")}
        </button>
        {scene && (
          <>
            <label>
              {tr("납품 연결 장면", "Scene linked to delivery")}
              <select
                value={scene.id}
                onChange={(e) => {
                  select(Number(e.target.value));
                  set("");
                }}
              >
                {items.map((s) => (
                  <option key={s.id} value={s.id}>
                    {s.date} {tr("· 장면", "· Scene")} {s.id}{" "}
                    {s.version
                      ? tr("· 저장본 ", "· Version ") + s.version
                      : tr("· 직접 첨부", "· Attached manually")}
                  </option>
                ))}
              </select>
            </label>
            <p>
              {tr(
                "파일은 기기 안에서만 비교합니다. 제작 관계는 작가의 설명이며 장면마다 마지막으로 연결한 납품본 한 개를 보관합니다.",
                "Files are compared locally. The creator describes their relationship. Only the last delivery file linked to each scene is kept.",
              )}
            </p>
            {[true, false].map((save) => (
              <label key={String(save)}>
                {save
                  ? tr(
                      "납품 파일 지정 또는 교체",
                      "Set or replace delivery file",
                    )
                  : tr("받은 파일 비교", "Compare received file")}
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
