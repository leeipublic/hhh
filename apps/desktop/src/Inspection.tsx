import { tr, locale } from "./i18n.js";
import { useLayoutEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { Icon } from "./Icons";
import { useText } from "./slots";
import s from "./work.module.css";

// The inspection result belongs to this dialog alone. Do not merge it into a row.
type Report = {
  format?: string;
  references?: { resolved: number; unresolved: number; partial: boolean };
  bytes: number;
  metrics: Record<string, number>;
  limits: string[];
};
const fields: () => Record<string, [string, string]> = () => ({
  characters: [tr("본문", "Text"), tr("자", " chars")],
  paragraphs: [tr("문단", "Paragraphs"), tr("개", "")],
  slides: [tr("슬라이드", "Slides"), tr("개", "")],
  worksheets: [tr("워크시트", "Worksheets"), tr("개", "")],
  populated_cells: [tr("내용이 있는 셀", "Nonempty cells"), tr("개", "")],
  formula_cells: [tr("수식 셀", "Formula cells"), tr("개", "")],
  layers: [tr("레이어", "Layers"), tr("개", "")],
  width: [tr("너비", "Width"), "px"],
  height: [tr("높이", "Height"), "px"],
  editor_seconds: [tr("편집기 누계", "Editor total"), tr("초", "s")],
  nodes: [tr("노드", "Nodes"), tr("개", "")],
  instances: [tr("인스턴스", "Instances"), tr("개", "")],
  external_declarations: [
    tr("외부 리소스 선언", "External resources"),
    tr("개", ""),
  ],
  labels: [tr("라벨", "Labels"), tr("개", "")],
  nodes_2d: [tr("2D 노드", "2D nodes"), tr("개", "")],
  declared_tracks: [tr("선언된 트랙", "Declared tracks"), tr("개", "")],
  object_blocks: [tr("오브젝트 블록", "Object blocks"), tr("개", "")],
  mesh_blocks: [tr("메시 블록", "Mesh blocks"), tr("개", "")],
  nonempty_sections: [
    tr("비어 있지 않은 구간", "Nonempty regions"),
    tr("개", ""),
  ],
  declared_items: [tr("선언된 항목", "Declared items"), tr("개", "")],
});
const notices = () =>
  new Map(
    Object.entries({
      busy: tr(
        "다른 파일을 분석하고 있습니다. 잠시 후 다시 시도하세요.",
        "Analyzing another file. Try again shortly.",
      ),
      cancelled: tr("분석이 취소되었습니다.", "Analysis canceled."),
      stale: tr(
        "파일이 바뀌었거나 저장 중입니다. 최신 기록에서 다시 시도하세요.",
        "The file changed or is being saved. Retry from the latest record.",
      ),
      directory_unavailable: tr(
        "파일 내부의 구간 목록을 읽을 수 없습니다.",
        "Could not read the list of file sections.",
      ),
      pdf_envelope_only: tr(
        "PDF의 외부 구조만 확인했습니다.",
        "Only the outer PDF structure was checked.",
      ),
      postscript_envelope_only: tr(
        "PostScript의 외부 구조만 확인했습니다.",
        "Only the outer PostScript structure was checked.",
      ),
      clip_envelope_only: tr(
        "CLIP의 외부 구조만 확인했습니다.",
        "Only the outer CLIP structure was checked.",
      ),
      project_xml_only: tr(
        "프로젝트 XML 구조만 확인했습니다.",
        "Only the project XML structure was checked.",
      ),
      container_unavailable: tr(
        "파일의 내부 구조를 읽을 수 없습니다.",
        "Could not read the internal file structure.",
      ),
      xml_size_limit: tr(
        "XML 분석 한도를 넘었습니다.",
        "XML analysis limit exceeded.",
      ),
      paragraph_alignment_unavailable: tr(
        "문단 간 대응을 확인할 수 없습니다.",
        "Could not match paragraphs.",
      ),
      encoded_samples_only: tr(
        "파일에 저장된 이미지 표본만 확인했습니다.",
        "Only image samples saved in the file were checked.",
      ),
      sample_comparison_unavailable: tr(
        "이미지 표본을 비교할 수 없습니다.",
        "Could not compare image samples.",
      ),
      part_details_unavailable: tr(
        "문서의 세부 항목을 읽을 수 없습니다.",
        "Could not read document details.",
      ),
      format_unconfirmed: tr(
        "파일 형식을 확인할 수 없습니다.",
        "Could not identify the file format.",
      ),
      limited: tr("분석 한도를 넘었습니다.", "Analysis limit exceeded."),
      unsupported: tr(
        "세부 분석을 지원하지 않는 형식입니다.",
        "Detailed analysis is unavailable for this format.",
      ),
      version_only: tr(
        "파일 버전만 확인할 수 있습니다.",
        "Only file versions can be checked.",
      ),
      damaged: tr(
        "파일이 손상되어 읽을 수 없습니다.",
        "File is damaged and unreadable.",
      ),
      mismatch: tr(
        "확장자와 파일 형식이 다릅니다.",
        "Extension and file format differ.",
      ),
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
  const wording = useText();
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
          fail(
            tr(
              "분석 결과를 확인할 수 없습니다.",
              "Analysis results unavailable.",
            ),
          );
        else setReport(result);
      },
      (reason) => {
        if (active)
          fail(
            notices().get(reason) ??
              tr(
                "파일을 확인할 수 없습니다. 실시간 기록을 켜고 최신 기록에서 다시 시도하세요.",
                "File unavailable. Enable live recording and retry from the latest record.",
              ),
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
        <h2 id="analysis-title">
          {tr("현재 파일 분석", "Analyze current file")}
        </h2>
        <button
          aria-label={tr("닫기", "Close")}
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
        {wording(
          "inspection.excluded",
          "이 기기에서만 확인할 수 있습니다. 내보내기에는 포함되지 않습니다.",
          "Available locally only. Excluded from exports.",
        )}
      </p>
      {error ? (
        <p role="alert">{error}</p>
      ) : !report ? (
        <p role="status">{tr("분석 중…", "Analyzing…")}</p>
      ) : (
        <>
          <div className={s.sample}>
            <p>
              {tr("파일 크기", "File size")}{" "}
              {report.bytes.toLocaleString(locale())}
              {tr("바이트", " bytes")}
            </p>
            {Object.entries(fields()).map(([key, [name, unit]]) =>
              valid(report.metrics[key]) ? (
                <p key={key}>
                  {name} {report.metrics[key].toLocaleString(locale())}
                  {unit}
                </p>
              ) : null,
            )}
          </div>
          {report.format === "tscn" && (
            <section
              aria-label={tr("직접 참조", "Direct references")}
              className={s.sample}
            >
              <strong>{tr("직접 참조", "Direct references")}</strong>
              {!referencesCurrent ? (
                <p>
                  {tr(
                    "이력이 바뀌어 직접 참조를 다시 확인해야 합니다.",
                    "History changed. Recheck direct references.",
                  )}
                </p>
              ) : report.references &&
                valid(report.references.resolved) &&
                valid(report.references.unresolved) &&
                typeof report.references.partial === "boolean" ? (
                <>
                  <p>
                    {tr(
                      "승인된 파일 목록을 기준으로 직접 참조 선언 수를 셉니다.",
                      "Counts direct reference declarations against the approved file list.",
                    )}
                  </p>
                  {report.references.partial && (
                    <p>{tr("일부만 집계했습니다.", "Partial count only.")}</p>
                  )}
                  <p>
                    {tr("연결 확인", "Resolved")}{" "}
                    {report.references.resolved.toLocaleString(locale())}
                    {tr("개 · 미해결", " · Unresolved")}{" "}
                    {report.references.unresolved.toLocaleString(locale())}
                    {tr("개", "")}
                  </p>
                </>
              ) : (
                <p>
                  {tr(
                    "직접 참조를 확인하지 못했습니다.",
                    "Could not verify direct references.",
                  )}
                </p>
              )}
            </section>
          )}
          {[
            ...new Set(
              report.limits.map(
                (limit) =>
                  notices().get(limit) ??
                  tr(
                    "일부 항목은 확인할 수 없습니다.",
                    "Some items are unavailable.",
                  ),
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
