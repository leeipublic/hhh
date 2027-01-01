import { invoke } from "@tauri-apps/api/core";
import {
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
  type RefObject,
} from "react";
import { t } from "./i18n";
import { RecordStart, type Draft, type Field } from "./RecordStart";
import {
  allowedChoices,
  hasWindow,
  noWindow,
  readChoices,
  summary,
  type RecordingOptions,
  type RecordingPreferences,
} from "./recordOptions";
import { CONSENT, media, requestId, type Support } from "./media";
import { useSlots } from "./slots";
import { message } from "./errorText";
import { Icon } from "./Icons";
import type { Project, Snapshot } from "./log";

type Start = {
  id: string;
  draft: Draft;
  prefs: RecordingPreferences;
  session?: string;
  track?: string;
  checkAfter?: number;
  submitted?: Snapshot;
  phase:
    | "waiting"
    | "connecting"
    | "confirming"
    | "saving"
    | "failed"
    | "unsaved";
};

function discard(d?: Draft) {
  if (d?.picked)
    void media("media_discard", { token: d.picked.token }).catch(() => {});
}

function save(
  id: string,
  { owner, revision }: RecordingPreferences,
  options: RecordingOptions | null,
  session?: string,
) {
  return invoke<RecordingPreferences>("recording_remember", {
    id,
    owner,
    revision,
    options,
    session,
  });
}

function connect(id: string, session: string, d: Draft) {
  const { images, video, mode, seconds } = d.options;
  return media("media_start", {
    project: id,
    session,
    request: d.request,
    token: d.picked!.token,
    consent: CONSENT,
    images,
    video,
    mode,
    interval: mode === "interval" ? seconds : undefined,
    masks: d.masks,
    autoTimelapse: {
      ...d.autoTimelapse,
      enabled: video && d.autoTimelapse.enabled,
    },
  });
}

// Keep following an accepted start while its folder is indexing, even if
// another project is selected. A poll, not the picker, confirms activation.
function useActivations(data: Snapshot) {
  const [all, change] = useState<Record<string, Start>>({});
  const update = (job: Start, changes?: Partial<Start>) =>
    change((prev) => {
      if (prev[job.id] !== job) return prev;
      const next = { ...prev };
      if (changes) next[job.id] = { ...job, submitted: undefined, ...changes };
      else delete next[job.id];
      return next;
    });
  const claimed = useRef(new WeakSet<Start>());
  useEffect(() => {
    for (const job of Object.values(all)) {
      const { id, draft, phase } = job;
      // A successful command can be followed by a failed state read.
      // Never infer cancellation from the snapshot that preceded the start.
      if (phase === "waiting" && job.submitted === data) continue;
      const p = data.projects.find((p) => p.id === id);
      if (phase === "waiting" && p?.index?.ticket) continue;
      const active = data.journal?.active[id];
      if (
        !active ||
        active.state !== "running" ||
        (job.session && job.session !== active.id)
      ) {
        discard(draft);
        update(job);
        continue;
      }
      const session = active.id;
      if (claimed.current.has(job) || phase === "failed" || phase === "unsaved")
        continue;
      if (phase === "waiting" && draft.picked) {
        claimed.current.add(job);
        if (Date.now() >= draft.picked.expiresAt) {
          discard(draft);
          update(job, { phase: "failed", session });
        } else {
          update(job, { session, phase: "connecting" });
        }
        continue;
      }
      if (phase === "connecting") {
        claimed.current.add(job);
        void connect(id, session, draft).then(
          (v) =>
            update(job, {
              phase: "confirming",
              track: v.track,
              checkAfter: Date.now() + 2000,
            }),
          () => {
            discard(draft);
            update(job, { phase: "failed" });
          },
        );
        continue;
      }
      if (phase === "confirming") {
        const status = data.media?.[id];
        const track = status?.tracks.find((w) => w.id === job.track);
        // A snapshot already in flight can predate media_start. Give the
        // host two seconds of polling before interpreting an absent track.
        if (!track) {
          if (Date.now() >= (job.checkAfter ?? 0))
            update(job, { phase: "failed" });
          continue;
        }
        // Minimized or momentarily hidden windows can recover in place.
        if (
          track.state === "connecting" ||
          track.state === "gap" ||
          track.state === "paused"
        )
          continue;
        if (
          track.state !== "recording" ||
          status?.session !== session ||
          (draft.options.images && status.imageError) ||
          status.images !== draft.options.images ||
          status.video !== draft.options.video
        ) {
          update(job, { phase: "failed" });
          continue;
        }
      }
      claimed.current.add(job);
      if (!draft.remember) {
        update(job);
        continue;
      }
      void save(id, job.prefs, draft.options, session).then(
        () => update(job),
        () => update(job, { phase: "unsaved", session }),
      );
    }
  }, [data, all]);
  return {
    all,
    add: (job: Start) => change((prev) => ({ ...prev, [job.id]: job })),
    update,
  };
}

export function useRecordingStart({
  data,
  p,
  excluded,
  busy,
  act,
  settings,
  button,
}: {
  data: Snapshot;
  p?: Project;
  excluded: string;
  busy: boolean;
  act: (
    name: string,
    args: Record<string, unknown>,
    importing: boolean,
    valid: () => boolean,
  ) => Promise<boolean | undefined>;
  settings: () => void;
  button: RefObject<HTMLButtonElement | null>;
}) {
  const { beforeStart, recordingContext } = useSlots();
  const jobs = useActivations(data);
  const id = p?.id ?? "";
  const enabled = !!(id && data.journal && data.recordingChoices);
  const session = data.journal?.active[id];
  const running = session?.state === "running";
  const job = jobs.all[id];
  const [support, setSupport] = useState<Support>();
  const [prefs, load] = useState<RecordingPreferences>();
  const [draft, set] = useState<Draft>();
  const [undo, restore] = useState<RecordingOptions>();
  const [error, fail] = useState<string>();
  const [attempt, reload] = useState(0);
  const [working, block] = useState(false);
  const lock = useRef(false);
  const version = useRef(0);
  const picked = useRef<Draft | undefined>(undefined);
  const apps = data.appRecording;
  const generation = recordingContext?.(data)?.generation;
  const scopeRevision = p?.scopeRevision ?? 0;
  useLayoutEffect(() => {
    const token = ++version.current;
    discard(picked.current);
    picked.current = undefined;
    set(undefined);
    load(undefined);
    restore(undefined);
    fail(undefined);
    if (!enabled) return;
    void Promise.all([
      readChoices(id),
      media("media_support", {}).catch(() => undefined),
    ]).then(
      ([choices, s]) => {
        if (token !== version.current) return;
        setSupport(s);
        load(choices);
      },
      () => {
        if (token === version.current)
          fail(t("recordingIndex.couldnTVerifySettings"));
      },
    );
    return () => {
      version.current++;
    };
  }, [
    enabled,
    id,
    scopeRevision,
    excluded,
    generation,
    apps?.mode,
    apps?.available,
    apps?.error,
    data.scenes,
    session?.id,
    session?.state,
    attempt,
  ]);
  const replace = (d?: Draft) => {
    if (picked.current?.picked?.token !== d?.picked?.token)
      discard(picked.current);
    picked.current = d;
    set(d);
  };
  useEffect(() => {
    if (!draft?.picked) return;
    const timer = window.setTimeout(
      () =>
        replace({ ...draft, picked: undefined, denied: "expired", masks: [] }),
      Math.max(0, draft.picked.expiresAt - Date.now()),
    );
    return () => clearTimeout(timer);
  }, [draft]);
  if (!enabled || !p) return;
  const allowed = allowedChoices(data, support);
  const previous = session ? prefs?.active : prefs?.options;
  const initial = previous ?? prefs?.options;
  const limited =
    !!initial &&
    ((!!prefs?.limitedApps && !session) ||
      (Object.keys(allowed) as Field[]).some(
        (k) => initial[k] && !allowed[k],
      ) ||
      (initial.video &&
        (!support?.modes.includes(initial.mode) ||
          (initial.mode === "interval" &&
            !support.intervals.includes(initial.seconds)))));
  function create(focus?: Field): Draft {
    const options = { ...initial! };
    for (const k of Object.keys(allowed) as Field[])
      if (!allowed[k]) options[k] = false;
    if (support && !support.modes.includes(options.mode))
      options.mode = support.modes[0] ?? "smart";
    if (support && !support.intervals.includes(options.seconds))
      options.seconds = support.intervals[0] ?? 1;
    if (session && !previous) options.apps = session.apps && allowed.apps;
    return {
      options: session ? noWindow(options) : options,
      remember: false,
      focus,
      request: requestId(),
      masks: [],
      autoTimelapse: { enabled: true, seconds: 60 },
    };
  }
  function edit(focus?: Field) {
    if (!prefs || busy || working || running || p?.index?.ticket) return;
    fail(undefined);
    restore(undefined);
    replace(create(focus));
  }
  async function exclusive(fn: (valid: () => boolean) => Promise<void>) {
    if (lock.current || busy) return;
    const captured = version.current;
    const valid = () => captured === version.current;
    lock.current = true;
    block(true);
    fail(undefined);
    try {
      await fn(valid);
    } catch (code) {
      if (valid()) {
        replace();
        fail(message(code));
      }
    } finally {
      lock.current = false;
      block(false);
    }
  }
  function forget(options: RecordingOptions | null) {
    void exclusive(async (valid) => {
      const next = await save(id, prefs!, options);
      if (!valid()) return;
      restore(options ? undefined : prefs!.options);
      load(next);
      replace();
    });
  }
  function pick(d: Draft) {
    const request = requestId();
    const clean = {
      ...d,
      focus: undefined,
      request,
      picked: undefined,
      denied: undefined,
      masks: [],
    };
    replace();
    void exclusive(async (valid) => {
      const args = { project: id, scopeRevision, request };
      if (!running && beforeStart) {
        if (
          !(await beforeStart({
            projectIds: [id],
            kind: session ? "resume" : "start",
          })) ||
          !valid()
        )
          return;
        const latest = await readChoices(id);
        if (!valid()) return;
        if (
          latest.owner !== prefs!.owner ||
          latest.revision !== prefs!.revision
        ) {
          load(latest);
          fail(message("consent_changed"));
          return;
        }
      }
      try {
        const selected =
          running && session
            ? await media("media_pick", { ...args, session: session.id })
            : await media("media_prepare", {
                ...args,
                owner: prefs!.owner,
                session: session?.id,
                options: d.options,
              });
        const next = { ...clean, picked: selected };
        if (valid()) replace(next);
        else discard(next);
      } catch (code) {
        if (valid())
          replace({
            ...clean,
            denied: code === "cancelled" ? undefined : String(code),
          });
      }
    });
  }
  function begin(d: Draft) {
    void exclusive(async (valid) => {
      picked.current = undefined;
      set(undefined);
      if (d.picked && Date.now() >= d.picked.expiresAt) {
        discard(d);
        replace({ ...d, picked: undefined, masks: [], denied: "expired" });
        return;
      }
      if (!running) {
        const { owner, revision } = prefs!;
        const plan = {
          owner,
          revision,
          scopeRevision,
          request: d.request,
          token: d.picked?.token,
          options: d.options,
        };
        const accepted = await act(
          session ? "work_action" : "start_tracking",
          {
            id,
            apps: { enabled: d.options.apps, remember: false },
            plan,
            ...(session
              ? { kind: "resume", session: session.id }
              : { exclusions: excluded.split("\n").filter(Boolean) }),
          },
          false,
          valid,
        );
        if (!accepted) {
          discard(d);
          if (valid()) reload((n) => n + 1);
          return;
        }
      }
      if (d.picked || d.remember)
        jobs.add({
          id,
          prefs: prefs!,
          draft: d,
          phase: "waiting",
          submitted: running ? undefined : data,
          session: session?.id,
        });
    });
  }
  const blocked = busy || working || !!p.index?.ticket || !prefs;
  const quick = !!prefs?.saved && !limited && !session && !excluded.trim();
  const windows = quick && hasWindow(prefs!.options);
  const opening = working
    ? t("recordingIndex.loading")
    : !prefs
      ? t("app.checkingSettings")
      : !quick
        ? t("recordStart.start")
        : windows
          ? t("recordStart.quick")
          : t("app.startRecording");
  const lastWindow =
    session &&
    !running &&
    allowed.images &&
    prefs?.saved &&
    hasWindow(prefs.options) &&
    (!prefs.options.video || allowed.video);
  const editButton = (
    <button disabled={blocked} onClick={() => edit()}>
      <Icon name="settings" />
      {t("recordStart.edit")}
    </button>
  );
  const add = () => {
    const d = create();
    replace({ ...d, options: noWindow(d.options) });
  };
  return {
    edit: !running && !blocked ? edit : undefined,
    add: !blocked && !job ? add : undefined,
    active: prefs?.active,
    refresh: () => reload((n) => n + 1),
    scope:
      prefs?.saved && initial && !limited
        ? summary(initial)
        : t("recordStart.base"),
    actions: (
      <>
        {(quick || session) && editButton}
        {lastWindow && (
          <button
            disabled={blocked}
            onClick={() => {
              const next = create();
              pick({
                ...next,
                options: {
                  ...next.options,
                  images: prefs.options.images,
                  video: prefs.options.video,
                  mode: prefs.options.mode,
                  seconds: prefs.options.seconds,
                },
              });
            }}
          >
            <Icon name="tile" />
            {t("recordStart.repick")}
          </button>
        )}
        {!session && (
          <button
            className="solid"
            ref={button}
            aria-disabled={blocked}
            onClick={() => {
              if (blocked) return;
              if (!quick) edit();
              else if (windows) pick(create());
              else begin(create());
            }}
          >
            <Icon name={windows ? "tile" : "play"} />
            {opening}
          </button>
        )}
      </>
    ),
    status: (
      <>
        {error && (
          <div role="alert">
            {error}{" "}
            <button onClick={() => reload((n) => n + 1)}>
              {t("recordingIndex.retry")}
            </button>
          </div>
        )}
        {undo && (
          <div role="status">
            {t("recordStart.forgot")}{" "}
            <button disabled={blocked} onClick={() => forget(undo)}>
              {t("recordStart.undo")}
            </button>
          </div>
        )}
        {job?.phase === "failed" && (
          <div role="alert">
            {t("recordStart.failed")}{" "}
            <button
              disabled={blocked}
              onClick={() => pick({ ...job.draft, remember: false })}
            >
              <Icon name="tile" />
              {t("recordStart.repick")}
            </button>
          </div>
        )}
        {job?.phase === "unsaved" && (
          <div role="alert">
            {t("recordStart.saveFailed")}{" "}
            <button
              disabled={blocked}
              onClick={() => jobs.update(job, { phase: "saving" })}
            >
              {t("recordStart.retrySave")}
            </button>
          </div>
        )}
        {(job?.phase === "connecting" || job?.phase === "confirming") && (
          <small role="status">{t("windowCapture.connecting")}</small>
        )}
      </>
    ),
    dialog: draft && prefs && (
      <RecordStart
        {...{
          p,
          apps,
          excluded,
          support,
          allowed,
          prefs,
          draft,
          limited,
          running,
        }}
        set={replace}
        busy={busy || working}
        paused={!!session && !running}
        close={() => replace()}
        forget={() => forget(null)}
        settings={() => {
          replace();
          settings();
        }}
        pick={() => pick(draft)}
        begin={(without) =>
          begin(
            without
              ? { ...draft, remember: false, options: noWindow(draft.options) }
              : draft,
          )
        }
      />
    ),
  };
}
