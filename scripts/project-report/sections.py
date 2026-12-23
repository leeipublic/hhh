"""Rows for the public report model. All units and references stay visible."""

from collections import Counter, defaultdict
from datetime import UTC, datetime, timedelta
from zoneinfo import ZoneInfo

SECTIONS = [
    "title",
    "overview",
    "days",
    "sessions",
    "intervals",
    "files",
    "events",
    "scenes",
    "apps",
    "appIntervals",
    "recordings",
    "exceptions",
    "verify",
]
LABELS = {
    "en": "Project record|Overview|Days|Sessions|Intervals|Files|Saves|Scenes|Apps|App activity|Recordings|Limits|Verification",
    "ko": "프로젝트 작업 기록서|개요|일별 기록|세션|작업 구간|파일|저장|장면|앱|앱 활동|녹화|제한 사항|검증",
    "fr": "Journal du projet|Résumé|Jours|Sessions|Intervalles|Fichiers|Sauvegardes|Scènes|Applications|Activité|Vidéos|Limites|Vérification",
    "it": "Registro del progetto|Riepilogo|Giorni|Sessioni|Intervalli|File|Salvataggi|Scene|App|Attività|Video|Limiti|Verifica",
    "es": "Registro del proyecto|Resumen|Días|Sesiones|Intervalos|Archivos|Guardados|Escenas|Aplicaciones|Actividad|Grabaciones|Límites|Verificación",
    "ja": "プロジェクト作業記録|概要|日別|セッション|区間|ファイル|保存|シーン|アプリ|アプリ使用|録画|制限|検証",
    "zh-Hans": "项目工作记录|概况|每日记录|会话|区间|文件|保存|场景|应用|应用活动|录像|限制|验证",
    "yue-Hant": "項目工作記錄|概覽|每日記錄|工作階段|區間|檔案|儲存|場景|應用程式|應用活動|錄影|限制|驗證",
}
GUIDE = {
    "en": "Check the signature in hhh. Compare the PDF SHA-256 received separately to detect replacement. A local signature cannot establish identity, authorship, time or completeness. The attachment is readable by anyone with this PDF.",
    "ko": "hhh에서 서명을 확인하세요. 파일 교체 여부는 별도로 받은 PDF 지문과 대조하세요. 자체 서명은 신원, 창작 사실, 기록 시점이나 누락 여부를 증명하지 않습니다. PDF를 받은 사람은 첨부 자료도 읽을 수 있습니다.",
    "fr": "Vérifiez la signature dans hhh et comparez le SHA-256 du PDF reçu séparément. La signature locale ne garantit ni identité, ni auteur, ni date, ni exhaustivité. La pièce jointe est lisible par tous les destinataires.",
    "it": "Verifica la firma in hhh e confronta il codice SHA-256 del PDF ricevuto separatamente. La firma locale non garantisce identità, paternità, data o completezza. Tutti i destinatari possono leggere l'allegato.",
    "es": "Verifica la firma en hhh y compara el SHA-256 del PDF recibido por separado. La firma local no acredita identidad, autoría, fecha ni integridad del historial. Los destinatarios pueden leer el adjunto.",
    "ja": "hhh で署名を確認し、別途受け取った PDF の SHA-256 と照合してください。自己署名は本人性、作者、時刻、記録の完全性を証明しません。受信者は添付ファイルを読めます。",
    "zh-Hans": "在 hhh 中检查签名，并与单独收到的 PDF SHA-256 比对。自签名不能证明身份、作者、时间或记录完整性。收件人均可读取附件。",
    "yue-Hant": "請在 hhh 檢查簽署，並與另行收到的 PDF SHA-256 比對。自簽署不能證明身分、作者、時間或記錄完整性。收件人均可讀取附件。",
}
# The public field codes are retained beside translated section names.
COLUMNS = {
    "days": ((150, 156, 109, 110), "Date|Running|E|C", "날짜|실행|저장|장면"),
    "sessions": (
        (58, 124, 124, 117, 102),
        "ID|Start|End|State|Running",
        "번호|시작|종료|종료 상태|실행",
    ),
    "intervals": ((58, 124, 124, 117, 102), "S|Start|End|Kind|Duration", "세션|시작|종료|구분|길이"),
    "files": (
        (56, 129, 75, 56, 209),
        "ID|Alias|Format|E|First / last",
        "번호|별칭|형식|저장|최초 / 최근",
    ),
    "events": (
        (43, 106, 99, 85, 142, 50),
        "ID|Observed|F/S / # / prev.|Source / edit|Value / delta / basis|C",
        "번호|관측|파일·세션 / 순번 / 이전|출처 / 정정|수치 / 증감 / 기준|장면",
    ),
    "scenes": ((58, 80, 128, 155, 104), "ID|E|Captured|Source|Image", "번호|저장|시각|출처|이미지"),
    "apps": ((60, 175, 120, 170), "ID|Label|Mode|Foreground", "번호|표시명|구분|전면"),
    "appIntervals": (
        (113, 105, 105, 87, 115),
        "S / Capture / A|Start|End|Kind|Reason",
        "세션 / 수집 / 앱|시작|종료|구분|사유",
    ),
    "recordings": (
        (54, 53, 92, 134, 192),
        "ID|S|Duration / start|Gaps|E / offset / kind",
        "번호|세션|길이 / 시작|공백|저장 / 위치 / 구분",
    ),
    "exceptions": ((175, 75, 275), "Kind|Count|Reason", "구분|건수|사유"),
}


def display(value):
    if value is None:
        return "?"
    if isinstance(value, bool):
        return "Y" if value else "N"
    return str(value)


def elapsed(value, scale=1000):
    """Show the exact duration, including the original subsecond precision."""
    if value is None:
        return "?"
    whole, fraction = divmod(abs(value), scale)
    hours, remainder = divmod(whole, 3600)
    minutes, seconds = divmod(remainder, 60)
    sign = "-" if value < 0 else ""
    suffix = f".{fraction:0{len(str(scale)) - 1}d}" if fraction else ""
    return f"{sign}{hours:02}:{minutes:02}:{seconds:02}{suffix}"


def rows(report, digest):
    korean = report["locale"] == "ko"
    offset = report["timeZone"]
    fixed = offset.startswith(("+", "-"))
    zone = datetime.strptime(offset, "%z").tzinfo if fixed else ZoneInfo(offset)
    offset = "UTC" + offset if fixed else offset
    epoch = datetime(1970, 1, 1, tzinfo=UTC)

    def instant(ms):
        return (epoch + timedelta(milliseconds=ms)).astimezone(zone)

    def stamp(ms):
        if ms is None:
            return "?"
        return (
            (instant(ms).replace(tzinfo=None) if fixed else instant(ms)).isoformat(" ", "milliseconds" if ms % 1000 else "seconds")
        )

    terms = (
        {
            "sessions": "세션",
            "events": "저장",
            "files": "파일",
            "scenes": "장면",
            "apps": "앱",
            "images": "이미지",
            "recordings": "녹화",
            "exceptions": "제한",
            "excluded": "제외",
            "workMs": "실행",
            "gapMs": "공백",
            "pauseMs": "정지",
            "includeImages": "장면 이미지 공개",
            "includeApps": "앱 활동 공개",
            "showAppNames": "앱 이름 공개",
            "full": "보관 이력 전체",
            "limited": "제한 있음",
            "running": "실행",
            "manual": "수동 정지",
            "foreground": "전면",
            "gap": "공백",
            "auto": "자동 정지",
            "local_snapshot": "저장 관측",
            "historical_import": "가져오기",
            "rescan": "재탐색",
            "closed": "종료",
            "ended": "종료",
            "hidden": "가림",
            "masked": "가명",
            "included": "수록",
            "unavailable": "미수집",
            "corrected": "정정",
            "records": "기록",
            "alias": "가명",
            "coverage": "수집 범위",
            "sync": "동기화",
            "app_captures": "앱 기록",
        }
        if korean
        else {
            "workMs": "Running",
            "gapMs": "Gaps",
            "pauseMs": "Pauses",
            "includeImages": "Images shared",
            "includeApps": "App activity shared",
            "showAppNames": "App names shared",
            "full": "Full retained history",
            "limited": "Limited history",
        }
    )

    def word(key):
        return terms.get(key, key)

    def entries(key):
        def value(k, v):
            if k.endswith("Ms"):
                return elapsed(v)
            if korean and isinstance(v, bool):
                return "예" if v else "아니요"
            return display(v)

        return "     ".join(f"{word(k)} {value(k, v)}" for k, v in report[key].items())

    def measurement(m):
        detail = [
            f"{m['key']} {display(m['value'])} {m['unit']}",
            display(m["delta"]),
            display(m["basisEventId"]),
        ]
        if m.get("reason"):
            detail.append(m["reason"])
        return " / ".join(detail)

    table = defaultdict(list)
    work, foreground = Counter(), Counter()
    index = defaultdict(list)
    days = defaultdict(lambda: [0, 0, 0])
    for i in report["intervals"]:
        a, b = i["startMs"], i["endMs"]
        table["intervals"].append((i["sessionId"], stamp(a), stamp(b), word(i["kind"]), elapsed(b - a)))
        if i["kind"] == "running":
            work[i["sessionId"]] += b - a
            while a < b:
                current = instant(a)
                midnight = datetime.combine(current.date() + timedelta(days=1), datetime.min.time(), zone)
                stop = min(b, round(midnight.timestamp() * 1000))
                if stop <= a:
                    raise ValueError("non-increasing calendar")
                days[current.date()][0] += stop - a
                a = stop
    for s in report["sessions"]:
        table["sessions"].append(
            (s["id"], stamp(s["startMs"]), stamp(s["endMs"]), word(s["endState"]), elapsed(work[s["id"]]))
        )
    for event in report["events"]:
        index[event["fileId"]].append(event["id"])
        if event["observedMs"] is not None:
            days[instant(event["observedMs"]).date()][1] += 1
        refs = " / ".join(
            map(display, (event["fileId"], event["sessionId"], event["sequence"], event["previousId"]))
        )
        metrics = [measurement(m) for m in event["measurements"]] + event["limits"]
        table["events"].append(
            (
                event["id"],
                stamp(event["observedMs"]),
                refs,
                word(event["source"]) + " / " + display(event["correction"]),
                "\n".join(metrics),
                " ".join(event["sceneIds"]),
            )
        )
    for f in report["files"]:
        refs = index[f["id"]]
        endpoints = " / ".join((refs[0], refs[-1])) if refs else "-"
        table["files"].append((f["id"], f["alias"], f["format"], len(refs), endpoints))
    utc_days = Counter()
    count = len(report["scenes"])
    for n, scene in enumerate(report["scenes"]):
        if scene["capturedMs"] is not None:
            days[instant(scene["capturedMs"]).date()][2] += 1
        elif scene.get("capturedDayUtc"):
            utc_days[scene["capturedDayUtc"]] += 1
        suffix = " *" if n in {0, (count - 1) // 3, (count - 1) * 2 // 3, count - 1} else ""
        table["scenes"].append(
            (
                scene["id"],
                scene["eventId"],
                (scene["capturedDayUtc"] + " UTC" if scene.get("capturedDayUtc") else stamp(scene["capturedMs"])),
                word(scene["source"]),
                word(scene["imageStatus"]) + suffix,
            )
        )
    previous = None
    for day, totals in sorted(days.items()):
        if previous and (day - previous).days > 1:
            table["days"].append(
                (f"{previous + timedelta(days=1)} - {day - timedelta(days=1)}", elapsed(0), 0, 0)
            )
        if utc_days:
            totals[2] = "?" if not totals[2] else str(totals[2]) + "+"
        table["days"].append((day, elapsed(totals[0]), *totals[1:]))
        previous = day
    for day, number in sorted(utc_days.items()):
        table["days"].append((day + " UTC", "-", "-", number))
    for a in report["appIntervals"]:
        start, end = a["startMs"], a["endMs"]
        if a["kind"] == "foreground":
            if start is None or end is None:
                foreground[a["appId"]] = None
            elif foreground[a["appId"]] is not None:
                foreground[a["appId"]] += end - start
        refs = " / ".join(map(display, (a["sessionId"], a["captureId"], a["appId"])))
        table["appIntervals"].append((refs, stamp(start), stamp(end), word(a["kind"]), a["reason"]))
    for app in report["apps"]:
        table["apps"].append((app["id"], app["label"] or app["id"], word(app["labelMode"]), elapsed(foreground[app["id"]])))
    coverage = []
    for r in report["recordings"]:
        start, duration = r.get("startedUs"), r["durationUs"]
        if start is not None and duration is not None:
            cursor = 0
            for gap in sorted(r["gaps"], key=lambda g: g["startUs"]):
                if gap["startUs"] > cursor:
                    coverage.append((start + cursor, start + min(duration,gap["startUs"])))
                cursor = max(cursor, gap["endUs"])
            if cursor < duration:
                coverage.append((start + cursor,start + duration))
        gaps = [f"{elapsed(g['startUs'], 1000000)} - {elapsed(g['endUs'], 1000000)}" for g in r["gaps"]]
        links = [" / ".join(map(display, (i["eventId"], elapsed(i["offsetUs"], 1000000), word(i["kind"])))) for i in r["links"]]
        table["recordings"].append(
            (r["id"], r["sessionId"], elapsed(duration, 1000000) + (" / " + stamp(start // 1000) if start is not None else ""), "\n".join(gaps), "\n".join(links))
        )
    for e in report["exceptions"]:
        table["exceptions"].append((word(e["kind"]), e["count"], word(e["reason"])))
    author = report["creatorLabel"]
    cutoff, issued, creator = (
        ("기준", "발급", "사용자 입력") if korean else ("Cutoff", "Issued", "User input")
    )
    start_times = [r["startMs"] for r in report["sessions"]]
    start_times.extend(r["observedMs"] for r in report["events"] if r["observedMs"] is not None)
    start_times.extend(r["capturedMs"] for r in report["scenes"] if r["capturedMs"] is not None)
    first = stamp(min(start_times)) if start_times else "?"
    period = "기록 기간" if korean else "Period"
    sources = Counter(e["source"] for e in report["events"])
    table["overview"] = [
        (report["projectLabel"],),
        (f"{period}   {first}   -   {stamp(report['cutoffMs'])}   {offset}",),
        (
            f"{cutoff}  {stamp(report['cutoffMs'])}     {issued}  {stamp(report['issuedMs'])}     {offset}",
        ),
        (
            f"{word(report['scope'])}    ·    {report['schema']}    ·    hhh {report['appVersion']}    ·    layout {report['layoutVersion']}    ·    {report['locale']}",
        ),
        (entries("totals"),),
        (entries("disclosures"),),
    ]
    if report["recordings"]:
        total = end = 0
        for a,b in sorted(coverage):
            total += max(0,b-max(a,end))
            end = max(end,b)
        known = all(r.get("startedUs") is not None and r["durationUs"] is not None for r in report["recordings"])
        heading = "중복과 공백을 뺀 녹화 시간" if korean else "Recorded time excluding gaps and overlaps"
        table["overview"].append((f"{heading}    {elapsed(total if known else None, 1000000)}",))
    if sources:
        table["overview"].append(("     ".join(f"{word(k)} {v}" for k, v in sources.items()),))
    if table.get("exceptions"):
        table["overview"].append(
            (
                "     ".join(
                    f"{kind} / {reason}  {display(count)}" for kind, count, reason in table["exceptions"]
                ),
            )
        )
    if author:
        table["overview"].insert(1, (f"{creator}    {author}",))
    table["verify"] = [(GUIDE[report["locale"]],), (f"record.json   SHA-256    {digest}",)]
    return table
