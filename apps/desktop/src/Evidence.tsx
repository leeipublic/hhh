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
      set("남아 있는 장면과 버전의 연결을 확인했습니다.");
    } catch {
      set(
        "기록을 확인할 수 없습니다. 누락되었거나 변경된 자료가 있는지 확인하세요.",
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
        set("이 화면은 128MB 이하 파일을 비교합니다.");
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
          ? "선택한 장면에 납품 파일의 지문을 연결했습니다."
          : same
            ? "기록한 납품 파일과 일치합니다."
            : "기록한 납품 파일과 다릅니다.",
      );
    } catch {
      set("이 장면에 연결된 납품본과 파일을 확인하세요.");
    } finally {
      wait(false);
    }
  }
  return (
    <details>
      <summary>기록의 근거 보기</summary>
      <fieldset disabled={busy}>
        <p>
          파일과 장면의 연결을 검사합니다. 전체 이력을 다시 만든 경우나 작가의
          신원, AI 사용 여부는 판단할 수 없습니다.
        </p>
        <button onClick={() => verify()}>기기 기록 검사</button>
        {scene && (
          <>
            <label>
              납품 연결 장면
              <select
                value={scene.id}
                onChange={(e) => {
                  select(Number(e.target.value));
                  set("");
                }}
              >
                {items.map((s) => (
                  <option key={s.id} value={s.id}>
                    {s.date} · 장면 {s.id}{" "}
                    {s.version ? "· 저장본 " + s.version : "· 직접 첨부"}
                  </option>
                ))}
              </select>
            </label>
            <p>
              파일은 기기 안에서만 비교합니다. 제작 관계는 작가의 설명이며
              장면마다 마지막으로 연결한 납품본 한 개를 보관합니다.
            </p>
            {[true, false].map((save) => (
              <label key={String(save)}>
                {save ? "납품 파일 지정 또는 교체" : "받은 파일 비교"}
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
