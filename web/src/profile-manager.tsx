import React, { useEffect, useRef, useState } from "react";
import {
  AlertCircle,
  Check,
  Network,
  Play,
  Square,
  RefreshCw,
  Server,
  ChevronRight,
} from "lucide-react";
import {
  type BatchAction,
  type BatchReport,
  type Profile,
  type Runtime,
  date,
} from "./api";
import { Badge, Button, Empty, ProcessStatus, Status } from "./components";
import { redactDiagnostic } from "./operations";

export const BATCH_LIMIT = 32;
export const batchLabels: Record<BatchAction, string> = {
  start: "启动",
  stop: "停止",
  restart: "重启",
};
export function canOperate(
  p: Profile,
  r: Runtime | undefined,
  action: BatchAction,
) {
  const st = r?.state ?? "stopped";
  if (action === "start")
    return (
      p.enabled &&
      !["running", "starting", "stopping", "restarting"].includes(st)
    );
  if (action === "stop")
    return !!r && !["stopped", "failed", "crashed", "exited"].includes(st);
  return p.enabled && !["starting", "stopping", "restarting"].includes(st);
}
export function profileEndpoint(p: Profile) {
  if (!p.server_addr) return "—";
  const host =
    p.server_addr.includes(":") && !p.server_addr.startsWith("[")
      ? "[" + p.server_addr + "]"
      : p.server_addr;
  return host + (p.server_port ? ":" + p.server_port : "");
}
type Props = {
  allProfiles: Profile[];
  visibleProfiles: Profile[];
  runtime: Runtime[];
  focusId?: string;
  selectedIds: string[];
  onFocus: (id: string) => void;
  onSelect: (ids: string[]) => void;
  onCommand: (p: Profile, action: BatchAction) => void;
  onBatch: (action: BatchAction) => void;
  onCreate: () => void;
  busy: boolean;
  pending: BatchAction | null;
  report: BatchReport | null;
  requestError: string;
  onClearReport: () => void;
  filteredCount: number;
};
export function ProfileManager({
  allProfiles,
  visibleProfiles,
  runtime,
  focusId,
  selectedIds,
  onFocus,
  onSelect,
  onCommand,
  onBatch,
  onCreate,
  busy,
  pending,
  report,
  requestError,
  onClearReport,
  filteredCount,
}: Props) {
  const [reportOpen, setReportOpen] = useState(true);
  useEffect(() => setReportOpen(true), [report?.finishedAt]);
  const set = new Set(selectedIds);
  const statuses = new Map(runtime.map((r) => [r.profile_id, r]));
  const selected = allProfiles.filter((p) => set.has(p.id));
  const visibleSelected = visibleProfiles.filter((p) => set.has(p.id)).length;
  const allVisible =
    visibleProfiles.length > 0 && visibleSelected === visibleProfiles.length;
  const checkbox = useRef<HTMLInputElement>(null);
  useEffect(() => {
    if (checkbox.current)
      checkbox.current.indeterminate = visibleSelected > 0 && !allVisible;
  }, [visibleSelected, allVisible]);
  const visibleNew = visibleProfiles
    .filter((p) => !set.has(p.id))
    .map((p) => p.id);
  const visibleAddFits = selectedIds.length + visibleNew.length <= BATCH_LIMIT;
  function toggleVisible() {
    if (allVisible) {
      const ids = new Set(visibleProfiles.map((p) => p.id));
      onSelect(selectedIds.filter((id) => !ids.has(id)));
    } else if (visibleAddFits) {
      onSelect([...selectedIds, ...visibleNew]);
    }
  }
  function toggle(id: string) {
    if (set.has(id)) onSelect(selectedIds.filter((x) => x !== id));
    else if (selectedIds.length < BATCH_LIMIT) onSelect([...selectedIds, id]);
  }
  const allowed = (action: BatchAction) =>
    selected.some((p) => canOperate(p, statuses.get(p.id), action));
  const actions: BatchAction[] = ["start", "stop", "restart"];
  const icons = { start: Play, stop: Square, restart: RefreshCw };
  const reportItems = report
    ? report.requested.map((id) => ({
        id,
        item: report.response.results.find((x) => x.id === id),
      }))
    : [];
  const success = reportItems.filter((x) => x.item?.ok).length;
  return (
    <>
      <div className="batch-toolbar" role="group" aria-label="批量操作">
        <div className="batch-selection">
          <span className="batch-count">{selectedIds.length || 0}</span>
          <div>
            <strong>已选择 {selectedIds.length} 个连接</strong>
            <small>
              当前页 {visibleSelected} 个 · 单次最多 {BATCH_LIMIT} 个
            </small>
          </div>
        </div>
        <div className="actions">
          {actions.map((a) => {
            const Icon = icons[a];
            return (
              <Button
                key={a}
                kind={a === "start" ? "primary" : ""}
                disabled={busy || !selected.length || !allowed(a)}
                onClick={() => onBatch(a)}
              >
                <Icon size={15} />
                {pending === a ? "处理中…" : "批量" + batchLabels[a]}
              </Button>
            );
          })}
          <Button
            kind="ghost"
            disabled={busy || !selectedIds.length}
            onClick={() => onSelect([])}
          >
            清除选择
          </Button>
        </div>
      </div>
      <p className="small muted batch-help">
        勾选多项后统一操作；是否成功以每个配置的实际结果为准。跨页选择会保留，批量操作范围为全部已选项。
      </p>
      {pending && (
        <div className="banner" role="status">
          <RefreshCw size={15} /> 正在批量{batchLabels[pending]}{" "}
          {selectedIds.length} 个连接，等待服务返回各项结果。
        </div>
      )}
      {requestError && (
        <div className="banner error" role="alert">
          <AlertCircle size={15} />
          {requestError}
        </div>
      )}
      {report && (
        <section className="batch-report" aria-label="批量操作结果">
          <div className="line batch-report-head">
            <div>
              <strong>批量{batchLabels[report.response.action]}结果</strong>
              <p className="small muted">
                {date(report.finishedAt)} · 共 {report.requested.length} 项
              </p>
            </div>
            <div className="line">
              <Badge kind="good">{success} 项成功</Badge>
              <Badge
                kind={
                  success === report.requested.length ? "neutral" : "danger"
                }
              >
                {report.requested.length - success} 项失败或未知
              </Badge>
              <button
                type="button"
                className="btn ghost"
                aria-expanded={reportOpen}
                onClick={() => setReportOpen(!reportOpen)}
              >
                {reportOpen ? "收起结果" : "展开结果"}
              </button>
              <Button kind="ghost" onClick={onClearReport}>
                关闭结果
              </Button>
            </div>
          </div>
          {reportOpen && (
            <>
              <p className="small muted" style={{ marginBottom: 7 }}>
                结果记录操作返回时状态；当前进程及登录状态见下方表格。
              </p>
              <div className="batch-results">
                {reportItems.map(({ id, item }) => (
                  <div className="batch-result-row" key={id}>
                    <strong>
                      {allProfiles.find((p) => p.id === id)?.name ?? id}
                    </strong>
                    {item?.ok ? (
                      <div className="line">
                        <Badge kind="good">操作完成</Badge>
                        <ProcessStatus state={item.status.state} reason={item.status.retry_reason} />
                        <Status runtime={item.status} />
                      </div>
                    ) : (
                      <span className="batch-item-error">
                        {item && !item.ok
                          ? redactDiagnostic(item.error)
                          : "服务未返回结果，状态未知"}
                      </span>
                    )}
                  </div>
                ))}
              </div>
            </>
          )}
        </section>
      )}
      {visibleProfiles.length ? (
        <div className="table-wrap profile-table-wrap">
          <table className="table profile-table">
            <thead>
              <tr>
                <th className="profile-check-cell">
                  <input
                    ref={checkbox}
                    type="checkbox"
                    aria-label="选择当前页全部连接"
                    title="只选择当前可见页"
                    checked={allVisible}
                    disabled={busy || (!allVisible && !visibleAddFits)}
                    onChange={toggleVisible}
                  />
                </th>
                <th>配置 / 服务器</th>
                <th>核心 / 协议</th>
                <th>进程 / 登录</th>
                <th>代理配置</th>
                <th>启用方式</th>
                <th>快速操作</th>
              </tr>
            </thead>
            <tbody>
              {visibleProfiles.map((p) => {
                const r = statuses.get(p.id);
                return (
                  <tr key={p.id} className={set.has(p.id) ? "row-checked" : ""}>
                    <td className="profile-check-cell">
                      <input
                        type="checkbox"
                        aria-label={"选择 " + p.name}
                        checked={set.has(p.id)}
                        disabled={
                          busy ||
                          (!set.has(p.id) && selectedIds.length >= BATCH_LIMIT)
                        }
                        onChange={() => toggle(p.id)}
                      />
                    </td>
                    <td>
                      <button
                        type="button"
                        className={
                          "profile-item table-profile-name " +
                          (focusId === p.id ? "selected" : "")
                        }
                        aria-pressed={focusId === p.id}
                        onClick={() => onFocus(p.id)}
                      >
                        <span className="profile-item-icon">
                          <Network size={18} />
                        </span>
                        <span className="profile-item-main">
                          <strong>{p.name}</strong>
                          <small className="mono">{profileEndpoint(p)}</small>
                        </span>
                        <ChevronRight size={13} />
                      </button>
                    </td>
                    <td>
                      <div className="profile-cell-stack">
                        <strong>{p.version}</strong>
                        <small>
                          {p.protocol?.toUpperCase() ?? "—"} ·{" "}
                          {p.auth_method?.toUpperCase() ?? "—"}
                        </small>
                      </div>
                    </td>
                    <td>
                      <div className="profile-cell-stack">
                        <ProcessStatus state={r?.state} reason={r?.retry_reason} />
                        <Status runtime={r} />
                      </div>
                    </td>
                    <td>
                      <div className="profile-cell-stack">
                        <strong>{p.proxy_count ?? "—"} 个配置代理</strong>
                        <small>
                          {p.proxy_types?.length
                            ? p.proxy_types
                                .map((t) => t.toUpperCase())
                                .join(" / ")
                            : "—"}
                        </small>
                        <small>
                          {r?.admin_ready ? "注册状态可查看" : "注册状态未核实"}
                        </small>
                      </div>
                    </td>
                    <td>
                      <div className="profile-cell-stack">
                        <Badge kind={p.enabled ? "good" : "neutral"}>
                          {p.enabled ? "已启用" : "已禁用"}
                        </Badge>
                        <small>{p.auto_start ? "自动启动" : "手动启动"}</small>
                      </div>
                    </td>
                    <td>
                      <div
                        className="row-actions"
                        role="group"
                        aria-label={p.name + " 操作"}
                      >
                        {actions.map((a) => {
                          const Icon = icons[a];
                          return (
                            <button
                              key={a}
                              className="icon-btn row-control"
                              type="button"
                              disabled={busy || !canOperate(p, r, a)}
                              onClick={() => onCommand(p, a)}
                              title={batchLabels[a] + " " + p.name}
                              aria-label={batchLabels[a] + " " + p.name}
                            >
                              <Icon size={15} />
                            </button>
                          );
                        })}
                      </div>
                    </td>
                  </tr>
                );
              })}
            </tbody>
          </table>
        </div>
      ) : (
        <Empty
          title={allProfiles.length ? "没有匹配的连接" : "尚未创建连接"}
          detail={
            allProfiles.length
              ? "请调整搜索或状态筛选。"
              : "安装核心后创建客户端配置。"
          }
          action={
            !allProfiles.length ? (
              <Button onClick={onCreate}>新建连接</Button>
            ) : undefined
          }
        />
      )}
      {filteredCount > BATCH_LIMIT && (
        <p className="small muted" style={{ marginTop: 8 }}>
          每次最多选择 {BATCH_LIMIT} 个配置；可分批操作。
        </p>
      )}
    </>
  );
}
