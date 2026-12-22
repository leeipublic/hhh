import { t as localize, tr, locale } from "./i18n.js";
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
  characters: [localize("inspection.text"), localize("inspection.chars")],
  paragraphs: [localize("inspection.paragraphs"), tr("개", "")],
  slides: [localize("inspection.slides"), tr("개", "")],
  worksheets: [localize("inspection.worksheets"), tr("개", "")],
  populated_cells: [localize("inspection.nonemptyCells"), tr("개", "")],
  formula_cells: [localize("inspection.formulaCells"), tr("개", "")],
  layers: [localize("inspection.layers"), tr("개", "")],
  width: [localize("inspection.width"), "px"],
  height: [localize("inspection.height"), "px"],
  editor_seconds: [
    localize("inspection.editorTotal"),
    localize("inspection.s"),
  ],
  nodes: [localize("inspection.nodes"), tr("개", "")],
  instances: [localize("inspection.instances"), tr("개", "")],
  external_declarations: [
    localize("inspection.externalResources"),
    tr("개", ""),
  ],
  labels: [localize("inspection.labels"), tr("개", "")],
  nodes_2d: [localize("inspection.item2dNodes"), tr("개", "")],
  declared_tracks: [localize("inspection.declaredTracks"), tr("개", "")],
  object_blocks: [localize("inspection.objectBlocks"), tr("개", "")],
  mesh_blocks: [localize("inspection.meshBlocks"), tr("개", "")],
  nonempty_sections: [localize("inspection.nonemptyRegions"), tr("개", "")],
  declared_items: [localize("inspection.declaredItems"), tr("개", "")],
});
const notices = () =>
  new Map(
    Object.entries({
      busy: localize("inspection.analyzingAnotherFileTryAgainShortly"),
      cancelled: localize("inspection.analysisCanceled"),
      stale: localize("inspection.theFileChangedOrIsBeingSaved"),
      directory_unavailable: localize("inspection.couldNotReadTheListOfFile"),
      pdf_envelope_only: localize(
        "inspection.onlyTheOuterPDFStructureWasChecked",
      ),
      postscript_envelope_only: localize(
        "inspection.onlyTheOuterPostScriptStructureWasChecked",
      ),
      clip_envelope_only: localize(
        "inspection.onlyTheOuterCLIPStructureWasChecked",
      ),
      project_xml_only: localize(
        "inspection.onlyTheProjectXMLStructureWasChecked",
      ),
      container_unavailable: localize(
        "inspection.couldNotReadTheInternalFileStructure",
      ),
      xml_size_limit: localize("inspection.xmlAnalysisLimitExceeded"),
      paragraph_alignment_unavailable: localize(
        "inspection.couldNotMatchParagraphs",
      ),
      encoded_samples_only: localize(
        "inspection.onlyImageSamplesSavedInTheFile",
      ),
      sample_comparison_unavailable: localize(
        "inspection.couldNotCompareImageSamples",
      ),
      part_details_unavailable: localize(
        "inspection.couldNotReadDocumentDetails",
      ),
      format_unconfirmed: localize("inspection.couldNotIdentifyTheFileFormat"),
      limited: localize("inspection.analysisLimitExceeded"),
      unsupported: localize(
        "inspection.detailedAnalysisIsUnavailableForThisFormat",
      ),
      version_only: localize("inspection.onlyFileVersionsCanBeChecked"),
      damaged: localize("inspection.fileIsDamagedAndUnreadable"),
      mismatch: localize("inspection.extensionAndFileFormatDiffer"),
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
          fail(localize("inspection.analysisResultsUnavailable"));
        else setReport(result);
      },
      (reason) => {
        if (active)
          fail(
            notices().get(reason) ??
              localize("inspection.fileUnavailableEnableLiveRecordingAndRetry"),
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
        <h2 id="analysis-title">{localize("inspection.analyzeCurrentFile")}</h2>
        <button
          aria-label={localize("inspection.close")}
          onClick={() => {
            ref.current?.close();
            close();
          }}
        >
          <Icon name="close" />
        </button>
      </header>
      <strong>{filename}</strong>
      <p className={s.notice}>{wording("inspection.excluded")}</p>
      {error ? (
        <p role="alert">{error}</p>
      ) : !report ? (
        <p role="status">{localize("inspection.analyzing")}</p>
      ) : (
        <>
          <div className={s.sample}>
            <p>
              {localize("inspection.fileSize")}{" "}
              {report.bytes.toLocaleString(locale())}
              {localize("inspection.bytes")}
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
              aria-label={localize("inspection.directReferences")}
              className={s.sample}
            >
              <strong>{localize("inspection.directReferences")}</strong>
              {!referencesCurrent ? (
                <p>
                  {localize("inspection.historyChangedRecheckDirectReferences")}
                </p>
              ) : report.references &&
                valid(report.references.resolved) &&
                valid(report.references.unresolved) &&
                typeof report.references.partial === "boolean" ? (
                <>
                  <p>
                    {localize(
                      "inspection.countsDirectReferenceDeclarationsAgainstTheApproved",
                    )}
                  </p>
                  {report.references.partial && (
                    <p>{localize("inspection.partialCountOnly")}</p>
                  )}
                  <p>
                    {localize("inspection.resolved")}{" "}
                    {report.references.resolved.toLocaleString(locale())}
                    {localize("inspection.unresolved")}{" "}
                    {report.references.unresolved.toLocaleString(locale())}
                    {tr("개", "")}
                  </p>
                </>
              ) : (
                <p>{localize("inspection.couldNotVerifyDirectReferences")}</p>
              )}
            </section>
          )}
          {[
            ...new Set(
              report.limits.map(
                (limit) =>
                  notices().get(limit) ??
                  localize("inspection.someItemsAreUnavailable"),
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
