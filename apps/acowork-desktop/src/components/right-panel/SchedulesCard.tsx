/**
 * SchedulesCard — bot 面板里的「定时任务」页（`AgentSetupSection` = `schedules`）。
 *
 * 为什么在 bot 面板而不是左栏第三条 band：cron 的后端边界就是
 * `/api/agents/{id}/cron`（实例级事实），它的权限也是 bot 自身的权限。放一个
 * 与「项目 / 工作流」平级的栏目，等于给一个不属于任何容器的东西造一个容器，
 * 还要再造一套成员 / 文档目录 / 群聊。
 *
 * 这一页只做三件事：看（下次运行 / 上次运行 / 已运行次数）、开（新条目）、
 * 改（启用停用 / 删除）。**不重算 cron**：`next_run_at` 由服务端给出，前端只
 * 格式化成本地时间 —— 两套匹配逻辑会漂移，而漂移的表现是"界面说 9 点、
 * 实际 17 点才跑"。
 */

import { useCallback, useEffect, useMemo, useState } from "react";
import { Trash2 } from "lucide-react";
import { useAgentStore } from "../../stores/agentStore";
import { useTranslation } from "../../i18n/useTranslation";
import { cn } from "../../lib/utils";
import {
  DIALOG_GHOST_BTN_CLASS,
  DIALOG_PRIMARY_BTN_CLASS,
} from "../../lib/dialogChrome";
import { Dropdown } from "../common/Dropdown";
import { StyledInput, StyledTextarea } from "../common/StyledInput";
import { Switch } from "../common/Switch";
import { ConfirmDialog } from "../common/ConfirmDialog";
import { useToast } from "../common/ToastProvider";
import { log } from "../../lib/logger";
import { SettingsBlock, SettingsRow, SettingsSection } from "../settings/SettingsSection";
import {
  CRON_PRESETS,
  createCron,
  deleteCron,
  listCrons,
  updateCron,
  type CronEntry,
} from "../../lib/cron-api";

const DEFAULT_SCHEDULE = "0 9 * * *";
/**
 * 触发时发出的 Intent action 名。它对用户没有意义（用户关心的是"要它做什么"），
 * 所以界面上不出现；manifest 里写了 trigger.action 的 bot 仍然走自己的名字。
 */
const CRON_ACTION = "cron_trigger";

/**
 * 这条日程要它做什么 —— 正文存在 `params.message`。
 *
 * `message` 不是随手起的名字：它是 Intent 正文的约定键（runtime
 * `intent_turn::PROSE_KEYS[0]`），模型面看到它与人读的执行记录都从这一个键
 * 取正文。空的 params 就是"把一个 bot 叫醒又什么都不说"，bot 只能自己瞎猜。
 */
function instructionOf(entry: CronEntry): string {
  const raw = (entry.params as { message?: unknown } | null | undefined)?.message;
  return typeof raw === "string" ? raw.trim() : "";
}

/** 本地时间展示；取不到时间就画「—」而不是 Invalid Date。 */
function formatWhen(iso: string | null): string {
  if (!iso) return "—";
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return "—";
  return d.toLocaleString();
}

export function SchedulesCard() {
  const { t } = useTranslation();
  const { addToast } = useToast();
  const selectedAgentId = useAgentStore((s) => s.selectedAgentId);

  const [entries, setEntries] = useState<CronEntry[]>([]);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [schedule, setSchedule] = useState(DEFAULT_SCHEDULE);
  const [instruction, setInstruction] = useState("");
  const [saving, setSaving] = useState(false);
  const [deleting, setDeleting] = useState<CronEntry | null>(null);

  const load = useCallback(async (agentId: string) => {
    setLoading(true);
    setError(null);
    try {
      setEntries(await listCrons(agentId));
    } catch (e) {
      log.warn("[schedules] list failed:", e);
      setError(e instanceof Error ? e.message : String(e));
      setEntries([]);
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    if (!selectedAgentId) {
      setEntries([]);
      return;
    }
    void load(selectedAgentId);
  }, [selectedAgentId, load]);

  const presetOptions = useMemo(
    () =>
      CRON_PRESETS.map((p) => ({
        value: p.value,
        label: `${t(`schedules.preset_${p.key}`)} · ${p.value}`,
      })),
    [t],
  );

  const handleAdd = useCallback(async () => {
    if (!selectedAgentId) return;
    const expr = schedule.trim();
    if (!expr) {
      addToast({ type: "error", message: t("schedules.scheduleRequired") });
      return;
    }
    const brief = instruction.trim();
    if (!brief) {
      addToast({ type: "error", message: t("schedules.instructionRequired") });
      return;
    }
    setSaving(true);
    try {
      await createCron(selectedAgentId, {
        schedule: expr,
        action: CRON_ACTION,
        params: { message: brief },
        timezone: "local",
      });
      await load(selectedAgentId);
      setInstruction("");
      addToast({ type: "success", message: t("schedules.created") });
    } catch (e) {
      log.warn("[schedules] create failed:", e);
      addToast({
        type: "error",
        message: e instanceof Error ? e.message : t("schedules.createFailed"),
      });
    } finally {
      setSaving(false);
    }
  }, [selectedAgentId, schedule, instruction, load, addToast, t]);

  const handleToggle = useCallback(
    async (entry: CronEntry, enabled: boolean) => {
      if (!selectedAgentId) return;
      // 乐观更新：开关按下去就该跟手。失败回滚并提示。
      setEntries((prev) =>
        prev.map((e) => (e.id === entry.id ? { ...e, enabled } : e)),
      );
      try {
        const updated = await updateCron(selectedAgentId, entry.id, { enabled });
        setEntries((prev) => prev.map((e) => (e.id === entry.id ? updated : e)));
      } catch (e) {
        log.warn("[schedules] toggle failed:", e);
        setEntries((prev) =>
          prev.map((x) => (x.id === entry.id ? { ...x, enabled: entry.enabled } : x)),
        );
        addToast({
          type: "error",
          message: e instanceof Error ? e.message : t("schedules.updateFailed"),
        });
      }
    },
    [selectedAgentId, addToast, t],
  );

  const confirmDelete = useCallback(async () => {
    const target = deleting;
    if (!selectedAgentId || !target) return;
    setDeleting(null);
    try {
      await deleteCron(selectedAgentId, target.id);
      setEntries((prev) => prev.filter((e) => e.id !== target.id));
      addToast({ type: "success", message: t("schedules.deleted") });
    } catch (e) {
      log.warn("[schedules] delete failed:", e);
      addToast({
        type: "error",
        message: e instanceof Error ? e.message : t("schedules.deleteFailed"),
      });
    }
  }, [deleting, selectedAgentId, addToast, t]);

  if (!selectedAgentId) {
    return (
      <div className="px-0.5 py-6 text-[length:var(--ui-text-size)] text-text-tertiary">
        {t("schedules.noAgent")}
      </div>
    );
  }

  return (
    <>
      <SettingsSection
        title={t("schedules.title")}
        trailing={
          loading ? (
            <span className="text-[length:var(--ui-text-chrome)] text-text-tertiary">
              {t("schedules.loading")}
            </span>
          ) : undefined
        }
      >
        {error && (
          <SettingsBlock>
            <div className="flex items-center justify-between gap-3">
              <span className="min-w-0 flex-1 truncate text-[length:var(--ui-text-size)] text-text-secondary">
                {t("schedules.loadFailed")}: {error}
              </span>
              <button
                type="button"
                className={cn(DIALOG_GHOST_BTN_CLASS, "shrink-0")}
                onClick={() => void load(selectedAgentId)}
              >
                {t("schedules.retry")}
              </button>
            </div>
          </SettingsBlock>
        )}

        {!error && entries.length === 0 && !loading && (
          <SettingsBlock>
            <p className="text-[length:var(--ui-text-size)] leading-relaxed text-text-tertiary">
              {t("schedules.empty")}
            </p>
          </SettingsBlock>
        )}

        {entries.map((entry) => (
          <SettingsBlock key={entry.id}>
            <div className="flex items-start gap-3">
              <div className="min-w-0 flex-1">
                <div className="flex items-center gap-2">
                  <code className="rounded bg-input-bg px-1.5 py-0.5 text-[length:var(--ui-text-chrome)] text-text-primary">
                    {entry.schedule}
                  </code>
                </div>
                <p className="mt-1 line-clamp-2 text-[length:var(--ui-text-size)] leading-relaxed text-text-secondary">
                  {instructionOf(entry) || "—"}
                </p>
                <dl className="mt-1.5 grid grid-cols-[auto_1fr] gap-x-3 gap-y-0.5 text-[length:var(--ui-text-meta)] text-text-tertiary">
                  <dt>{t("schedules.nextRun")}</dt>
                  <dd className="tabular-nums">
                    {entry.enabled ? formatWhen(entry.next_run_at) : t("schedules.paused")}
                  </dd>
                  <dt>{t("schedules.lastRun")}</dt>
                  <dd className="tabular-nums">{formatWhen(entry.last_run_at)}</dd>
                  <dt>{t("schedules.runCount")}</dt>
                  <dd className="tabular-nums">
                    {entry.max_runs != null
                      ? `${entry.run_count} / ${entry.max_runs}`
                      : entry.run_count}
                  </dd>
                </dl>
              </div>
              <div className="flex shrink-0 items-center gap-1">
                <Switch
                  size="sm"
                  checked={entry.enabled}
                  onChange={(v) => void handleToggle(entry, v)}
                  aria-label={
                    entry.enabled ? t("schedules.disable") : t("schedules.enable")
                  }
                />
                <button
                  type="button"
                  className="rounded p-1.5 text-text-tertiary transition-colors hover:bg-surface-hover hover:text-text-primary"
                  aria-label={t("schedules.delete")}
                  title={t("schedules.delete")}
                  onClick={() => setDeleting(entry)}
                >
                  <Trash2 className="h-3.5 w-3.5" />
                </button>
              </div>
            </div>
          </SettingsBlock>
        ))}
      </SettingsSection>

      <SettingsSection title={t("schedules.addTitle")}>
        <SettingsRow
          controlGrow
          title={t("schedules.preset")}
          control={
            <Dropdown
              id="cron-preset"
              value={CRON_PRESETS.some((p) => p.value === schedule) ? schedule : ""}
              onChange={(v) => {
                if (v) setSchedule(v);
              }}
              disabled={saving}
              aria-label={t("schedules.preset")}
              options={[{ value: "", label: t("schedules.presetCustom") }, ...presetOptions]}
              className="w-full"
            />
          }
        />
        <SettingsRow
          controlGrow
          title={t("schedules.schedule")}
          description={t("schedules.scheduleHint")}
          control={
            <StyledInput
              id="cron-schedule"
              value={schedule}
              onChange={(e) => setSchedule(e.target.value)}
              disabled={saving}
              spellCheck={false}
              placeholder="0 9 * * *"
              aria-label={t("schedules.schedule")}
              className="w-full font-mono"
            />
          }
        />
        <SettingsRow
          controlGrow
          title={t("schedules.instruction")}
          description={t("schedules.instructionHint")}
          control={
            <StyledTextarea
              id="cron-instruction"
              value={instruction}
              onChange={(e) => setInstruction(e.target.value)}
              disabled={saving}
              rows={3}
              placeholder={t("schedules.instructionPlaceholder")}
              aria-label={t("schedules.instruction")}
              className="w-full"
            />
          }
        />
        <SettingsBlock>
          <button
            type="button"
            disabled={saving}
            onClick={() => void handleAdd()}
            className={cn(DIALOG_PRIMARY_BTN_CLASS, "w-full disabled:cursor-not-allowed")}
          >
            {saving ? t("schedules.saving") : t("schedules.add")}
          </button>
          <p className="mt-2 text-[length:var(--ui-text-meta)] leading-relaxed text-text-tertiary">
            {t("schedules.timezoneNote")}
          </p>
        </SettingsBlock>
      </SettingsSection>

      {deleting && (
        <ConfirmDialog
          open
          title={t("schedules.delete")}
          message={t("schedules.deleteConfirm", { schedule: deleting.schedule })}
          confirmLabel={t("schedules.delete")}
          destructive
          onConfirm={() => void confirmDelete()}
          onCancel={() => setDeleting(null)}
        />
      )}
    </>
  );
}