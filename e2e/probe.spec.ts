import { expect, test, type Page } from "@playwright/test";
// Formats the engine can only detect, and files it could not fully read, show
// a warning in the work history instead of metrics that are no longer true.
// The bridge is synthetic; nothing leaves the page.

type Probe = {
  id: number;
  relative: string;
  record: {
    observed_at: string;
    observation: {
      source: string;
      format: string;
      state: string;
      limits: string[];
      metrics?: Record<string, number>;
    };
  };
};

async function serve(page: Page, project: () => object) {
  await page.exposeFunction("probeHost", (command: string) =>
    command === "state"
      ? { projects: [project()], apps: [], autostart: false }
      : command === "activity_support"
        ? "session_unverified"
        : Promise.reject(new Error(command)),
  );
  await page.addInitScript(() =>
    Object.assign(window, {
      __TAURI_INTERNALS__: { invoke: Reflect.get(window, "probeHost") },
    }),
  );
  await page.goto("/");
  return page.getByRole("region", { name: "작업 이력" });
}

const observed = "2026-12-14T11:00:00Z";

test("version-only first saves explain the analysis limit", async ({
  page,
}) => {
  const rows: Probe[] = [];
  for (const format of ["dwg", "blend", "rpp"])
    for (let copy = 0; copy < 3; copy++) {
      const n = rows.length;
      rows.push({
        id: n + 1,
        relative: `scene${n}.${format}`,
        record: {
          observed_at: observed,
          observation: {
            source: "local_snapshot",
            format,
            state: "baseline",
            limits: ["format_unconfirmed", "baseline", "unsupported"],
          },
        },
      });
    }
  const history = await serve(page, () => ({
    id: "ab".repeat(32),
    name: "합성 시험",
    tracking: false,
    pending: 0,
    error: null,
    rows,
  }));
  await expect(
    history.getByText("내부 구조 미확인", { exact: true }),
  ).toHaveCount(rows.length);
  await expect(
    history
      .locator("[data-observation] strong")
      .filter({ hasText: "최초 등록" }),
  ).toHaveCount(rows.length);
  await expect(history).not.toContainText("기준 저장");
});

test("a damaged or limited save hides its old metrics until a clean recheck", async ({
  page,
}) => {
  const rows: Probe[] = ["damaged", "limited"].map((limit, i) => ({
    id: i + 1,
    relative: `scene${i}.tscn`,
    record: {
      observed_at: observed,
      observation: {
        source: "rescan",
        state: "baseline",
        format: "tscn",
        limits: [limit],
        metrics: { nodes: 99 },
      },
    },
  }));
  const history = await serve(page, () => ({
    id: "test",
    name: "작업",
    tracking: true,
    pending: 0,
    rows,
  }));
  await expect(history).toContainText("파일 손상");
  await expect(history).toContainText("분석 한도 초과");
  await expect(history).not.toContainText("99개");
  // The next poll sees a recheck that read the first file without trouble.
  rows[0].record.observation.limits = [];
  rows[0].record.observation.metrics = { nodes: 2 };
  await expect(history).toContainText("노드 2개");
  await expect(history).not.toContainText("파일 손상");
  await expect(history).toContainText("분석 한도 초과");
});
