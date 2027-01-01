import { useEffect, useMemo, useRef, useState } from "react";
import { CloudDownload, RefreshCw, Trash2 } from "lucide-react";
import { api, date, exportText, size, type Profile } from "./api";
import { Badge, Button, Card, Field, Modal, Pagination, type Notice } from "./components";
import { sameSnapshot } from "./hooks";
import {
  diagnosticReport, readDiagnostics, redactDiagnostic,
  type DiagnosticCheck, type Diagnostics,
} from "./operations";

const pageSize = 20;
const severity = {
  error: { label: "错误", badge: "danger" },
  warn: { label: "警告", badge: "warn" },
  info: { label: "信息", badge: "neutral" },
};

export function DiagnosticsPanel({ active, profiles, desktop, unauthorized }: {
  active: boolean;
  profiles: Profile[];
  desktop: boolean;
  unauthorized: (error: unknown) => boolean;
}) {
  const [snapshot, setSnapshot] = useState<Diagnostics | null>(null);
  const [readError, setReadError] = useState("");
  const [checkedAt, setCheckedAt] = useState<number>();
  const [revision, setRevision] = useState(0);
  const [checking, setChecking] = useState(false);
  const [notice, setNotice] = useState<Notice | null>(null);
  const [action, setAction] = useState<"download" | "clear" | null>(null);
  const [confirm, setConfirm] = useState(false);
  const [scope, setScope] = useState("all");
  const [level, setLevel] = useState("all");
  const [page, setPage] = useState(0);
  const read = useRef<AbortController | null>(null);
  const operation = useRef<AbortController | null>(null);
  const clearing = action === "clear";

  useEffect(() => () => operation.current?.abort(), []);
  useEffect(() => {
    if (!active || clearing) return;
    const ctrl = new AbortController();
    read.current = ctrl;
    let timer: ReturnType<typeof setTimeout>;
    const run = async () => {
      if (ctrl.signal.aborted) return;
      setChecking(true);
      try {
        const response = await api<Diagnostics>("/diagnostics", "GET", undefined, ctrl.signal);
        if (ctrl.signal.aborted) return;
        const next = readDiagnostics(response);
        setSnapshot(old => sameSnapshot(old, next));
        setCheckedAt(Date.now());
        setReadError("");
      } catch (e) {
        if (!ctrl.signal.aborted && !unauthorized(e)) setReadError(redactDiagnostic(String(e)));
      } finally {
        if (!ctrl.signal.aborted) {
          setChecking(false);
          timer = setTimeout(run, 15_000);
        }
      }
    };
    void run();
    return () => { ctrl.abort(); clearTimeout(timer); };
  }, [active, clearing, revision]);

  const names = useMemo(() => {
    const map = new Map(profiles.map(p => [p.id, p.name]));
    let unknown = 0;
    for (const {profile_id: id} of [...snapshot?.checks ?? [], ...snapshot?.events ?? []]) {
      if (id && !map.has(id)) map.set(id, "历史连接 " + ++unknown);
    }
    return map;
  }, [profiles, snapshot]);
  const {events, checks} = useMemo(() => {
    const matches = (row: DiagnosticCheck) =>
      (scope === "all" || scope === (row.profile_id ?? "system")) &&
      (level === "all" || row.level === level);
    return {
      events: snapshot?.events.filter(matches).reverse() ?? [],
      checks: snapshot?.checks.filter(matches) ?? [],
    };
  }, [snapshot, scope, level]);
  const currentPage = Math.min(page, Math.max(0, Math.ceil(events.length / pageSize) - 1));
  const blocked = !active || !!action || !snapshot || !!readError;
  const perform = async (kind: "download" | "clear") => {
    if (blocked || operation.current) return;
    const ctrl = new AbortController();
    operation.current = ctrl;
    setNotice(null);
    setAction(kind);
    try {
      if (kind === "clear") {
        // A read begun before the clear must never repopulate the timeline.
        read.current?.abort();
        const result = await api<{ok: boolean}>("/diagnostics/clear", "POST", undefined, ctrl.signal);
        if (ctrl.signal.aborted) return;
        if (result?.ok !== true) throw Error("清除结果未知，请重新自检核对。");
        setSnapshot(null);
        setCheckedAt(undefined);
        setScope("all");
        setLevel("all");
        setPage(0);
        setNotice({kind: "success", text: "已清空诊断历史，后续事件将继续记录。"});
      } else {
        await exportText("frp-pilot-diagnostics.txt", diagnosticReport(checks, events), desktop, ctrl.signal);
        if (!ctrl.signal.aborted) setNotice({kind: "success", text: "已提交诊断下载，请检查保存结果并在分享前复核内容。"});
      }
    } catch (e) {
      if (!ctrl.signal.aborted && !unauthorized(e)) setNotice({kind: "error", text: redactDiagnostic(String(e))});
    } finally {
      if (!ctrl.signal.aborted) {
        if (kind === "clear") setRevision(v => v + 1);
        operation.current = null;
        setAction(null);
        setConfirm(false);
      }
    }
  };
  const renderRow = (row: DiagnosticCheck, index: number, timestamp?: number) => (
    <li key={index} className={"diagnostic-row diagnostic-" + row.level}>
      <Badge kind={severity[row.level].badge}>{severity[row.level].label}</Badge>
      <div>
        <div className="diagnostic-meta small muted">
          {timestamp !== undefined && <time>{date(timestamp)}</time>}
          <span>{row.profile_id ? names.get(row.profile_id) : "系统"}</span>
          <code>{row.code}</code>
        </div>
        <p>{row.message}</p>
      </div>
    </li>
  );

  return <div className="diagnostics">
    <Card title="本机自检" subtitle="只读取管理服务当前状态，不会访问远端、运行开机任务或中断连接。"
      action={<Button disabled={checking || clearing || !active} onClick={() => setRevision(v => v + 1)}>
        <RefreshCw size={14}/>{checking ? "自检中…" : "重新自检"}
      </Button>}>
      {readError && <p className="banner error" role="alert">{readError}{snapshot && " 下方为上次成功读取的快照。"}</p>}
      {notice && <p className={"banner " + notice.kind} role="status">{notice.text}</p>}
      {snapshot && <>
        <div className="diagnostic-tools">
          <Field label="诊断范围">
            <select value={scope} onChange={e => {setScope(e.target.value); setPage(0);}}>
              <option value="all">系统和全部连接</option>
              <option value="system">仅系统</option>
              {scope !== "all" && scope !== "system" && !names.has(scope) && <option value={scope}>已移除连接</option>}
              {[...names].map(([id, name]) => <option key={id} value={id}>{name}</option>)}
            </select>
          </Field>
          <Field label="诊断级别">
            <select value={level} onChange={e => {setLevel(e.target.value); setPage(0);}}>
              <option value="all">全部级别</option>
              {Object.entries(severity).map(([value, item]) => <option key={value} value={value}>{item.label}</option>)}
            </select>
          </Field>
          <span className="small muted">最近自检 {date(checkedAt)}</span>
        </div>
        {checks.length ? <ul className="diagnostic-list checks" aria-label="当前自检结果">
          {checks.map((row, index) => renderRow(row, index))}
        </ul> : <p className="small muted">当前筛选下没有自检项。</p>}
      </>}
    </Card>
    {snapshot && <Card title="启动与恢复记录"
      subtitle={`按 UTC 日期保留最近 ${snapshot.retention_days} 天，每日最多 ${snapshot.daily_limit} 条，总容量上限 ${size(snapshot.max_bytes)}。以本地时间显示最近 500 条。`}
      action={<Badge kind={snapshot.enabled && snapshot.healthy ? "good" : "warn"}>
        {!snapshot.enabled ? "未持久化" : snapshot.healthy ? "存储正常" : "存储异常"}
      </Badge>}>
      {(!snapshot.enabled || !snapshot.healthy) && <p className="banner error" role="alert">
        诊断记录可能不完整，请检查数据目录的写入权限和可用空间，然后重新自检。
      </p>}
      {snapshot.dropped > 0 && <p className="banner" role="status">有 {snapshot.dropped} 条事件未能记录，历史可能不完整。</p>}
      <div className="actions">
        <Button disabled={blocked || !(events.length || checks.length)} onClick={() => void perform("download")}>
          <CloudDownload size={14}/>{action === "download" ? "准备下载…" : "下载脱敏诊断"}
        </Button>
        <Button kind="danger" disabled={blocked || !snapshot.enabled || (!snapshot.events.length && snapshot.healthy)} onClick={() => setConfirm(true)}>
          <Trash2 size={14}/>清空诊断历史
        </Button>
        <span className="small muted">下载包含筛选后的自检和 {events.length} 条事件，连接名及 ID 已匿名化。</span>
      </div>
      {events.length ? <ul className="diagnostic-list" aria-label="诊断历史">
        {events.slice(currentPage * pageSize, (currentPage + 1) * pageSize).map((row, index) => renderRow(row, index, row.timestamp))}
      </ul> : <p className="diagnostic-empty small muted">{snapshot.events.length ? "没有匹配的历史事件。" : "暂无历史事件。"}</p>}
      <Pagination page={currentPage} total={events.length} limit={pageSize} onPage={setPage} label="诊断历史分页"/>
    </Card>}
    {confirm && <Modal title="清空全部诊断历史？" dismissible={!clearing} onClose={() => setConfirm(false)}>
      <p>将永久清除系统和所有连接的历史事件，包括筛选外的记录。当前连接、配置和各客户端的实时日志均保留。</p>
      <div className="modal-footer">
        <Button disabled={clearing} onClick={() => setConfirm(false)}>取消</Button>
        <Button kind="danger" disabled={blocked} onClick={() => void perform("clear")}>{clearing ? "清空中…" : "确认清空全部"}</Button>
      </div>
    </Modal>}
  </div>;
}
