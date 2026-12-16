import { useLayoutEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { Icon } from "./Icons";
import s from "./work.module.css";

// The inspection result belongs to this dialog alone. Do not merge it into a row.
type Report = {
  format?: string;
  references?: { resolved: number; unresolved: number; partial: boolean };
  bytes: number;
  metrics: Record<string, number>;
  limits: string[];
};
const fields: Record<string, [string, string]> = {
  characters: ["본문", "자"],
  paragraphs: ["문단", "개"],
  slides: ["슬라이드", "개"],
  worksheets: ["워크시트", "개"],
  populated_cells: ["내용이 있는 셀", "개"],
  formula_cells: ["수식 셀", "개"],
  layers: ["레이어", "개"],
  width: ["너비", "px"],
  height: ["높이", "px"],
  editor_seconds: ["편집기 누계", "초"],
  nodes: ["노드", "개"],
  instances: ["인스턴스", "개"],
  external_declarations: ["외부 리소스 선언", "개"],
  labels: ["라벨", "개"],
  nodes_2d: ["2D 노드", "개"],
  declared_tracks: ["선언된 트랙", "개"],
  object_blocks: ["오브젝트 블록", "개"],
  mesh_blocks: ["메시 블록", "개"],
  nonempty_sections: ["비어 있지 않은 구간", "개"],
  declared_items: ["선언된 항목", "개"],
};
const notices = new Map(
  Object.entries({
    busy: "다른 파일을 분석하고 있습니다. 잠시 후 다시 시도하세요.",
    cancelled: "분석이 취소되었습니다.",
    stale: "파일이 바뀌었거나 저장 중입니다. 최신 기록에서 다시 시도하세요.",
    directory_unavailable: "파일 내부의 구간 목록을 읽을 수 없습니다.",
    pdf_envelope_only: "PDF의 외부 구조만 확인했습니다.",
    postscript_envelope_only: "PostScript의 외부 구조만 확인했습니다.",
    clip_envelope_only: "CLIP의 외부 구조만 확인했습니다.",
    project_xml_only: "프로젝트 XML 구조만 확인했습니다.",
    container_unavailable: "파일의 내부 구조를 읽을 수 없습니다.",
    xml_size_limit: "XML 분석 한도를 넘었습니다.",
    paragraph_alignment_unavailable: "문단 간 대응을 확인할 수 없습니다.",
    encoded_samples_only: "파일에 저장된 이미지 표본만 확인했습니다.",
    sample_comparison_unavailable: "이미지 표본을 비교할 수 없습니다.",
    part_details_unavailable: "문서의 세부 항목을 읽을 수 없습니다.",
    format_unconfirmed: "파일 형식을 확인할 수 없습니다.",
    limited: "분석 한도를 넘었습니다.",
    unsupported: "세부 분석을 지원하지 않는 형식입니다.",
    version_only: "파일 버전만 확인할 수 있습니다.",
    damaged: "파일이 손상되어 읽을 수 없습니다.",
    mismatch: "확장자와 파일 형식이 다릅니다.",
  }),
);
const valid = (n: number) => Number.isSafeInteger(n) && n >= 0;
export function inspect(id: string, rowId: number) {
  return invoke<Report>("inspect_record", { id, rowId });
}
export function Inspection({
  request,
  referencesCurrent,
  filename,
  close,
}: {
  referencesCurrent: boolean;
  request: Promise<Report>;
  filename: string;
  close: () => void;
}) {
  const ref = useRef<HTMLDialogElement>(null);
  const [report, setReport] = useState<Report>();
  const [error, fail] = useState("");
  useLayoutEffect(() => {
    const el = ref.current!;
    let active = true;
    el.showModal();
    request.then(
      (result) => {
        if (!active) return;
        if (
          !result ||
          !valid(result.bytes) ||
          !result.metrics ||
          !Array.isArray(result.limits)
        )
          fail("분석 결과를 확인할 수 없습니다.");
        else setReport(result);
      },
      (reason) => {
        if (active)
          fail(
            notices.get(reason) ??
              "파일을 확인할 수 없습니다. 실시간 기록을 켜고 최신 기록에서 다시 시도하세요.",
          );
      },
    );
    return () => {
      active = false;
      el.close();
    };
  }, [request]);
  return (
    <dialog
      ref={ref}
      className={s.preview}
      aria-labelledby="analysis-title"
      onCancel={close}
    >
      <header>
        <h2 id="analysis-title">현재 파일 분석</h2>
        <button
          aria-label="닫기"
          onClick={() => {
            ref.current?.close();
            close();
          }}
        >
          <Icon name="close" />
        </button>
      </header>
      <strong>{filename}</strong>
      <p className={s.notice}>
        이 기기에서만 확인할 수 있습니다. 내보내기에는 포함되지
        않습니다.
      </p>
      {error ? (
        <p role="alert">{error}</p>
      ) : !report ? (
        <p role="status">분석 중…</p>
      ) : (
        <>
          <div className={s.sample}>
            <p>파일 크기 {report.bytes.toLocaleString("ko-KR")}바이트</p>
            {Object.entries(fields).map(([key, [name, unit]]) =>
              valid(report.metrics[key]) ? (
                <p key={key}>
                  {name} {report.metrics[key].toLocaleString("ko-KR")}
                  {unit}
                </p>
              ) : null,
            )}
          </div>
          {report.format === "tscn" && (
            <section aria-label="직접 참조" className={s.sample}>
              <strong>직접 참조</strong>
              {!referencesCurrent ? (
                <p>이력이 바뀌어 직접 참조를 다시 확인해야 합니다.</p>
              ) : report.references &&
                valid(report.references.resolved) &&
                valid(report.references.unresolved) &&
                typeof report.references.partial === "boolean" ? (
                <>
                  <p>승인된 파일 목록을 기준으로 직접 참조 선언 수를 셉니다.</p>
                  {report.references.partial && <p>일부만 집계했습니다.</p>}
                  <p>
                    연결 확인{" "}
                    {report.references.resolved.toLocaleString("ko-KR")}개 ·
                    미해결{" "}
                    {report.references.unresolved.toLocaleString("ko-KR")}개
                  </p>
                </>
              ) : (
                <p>직접 참조를 확인하지 못했습니다.</p>
              )}
            </section>
          )}
          {[
            ...new Set(
              report.limits.map(
                (limit) =>
                  notices.get(limit) ?? "일부 항목은 확인할 수 없습니다.",
              ),
            ),
          ].map((message) => (
            <p className={s.notice} key={message}>
              {message}
            </p>
          ))}
        </>
      )}
    </dialog>
  );
}
