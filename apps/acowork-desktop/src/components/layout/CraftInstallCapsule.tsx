// SPDX-License-Identifier: Apache-2.0
// Copyright the ACowork project contributors.
//
// Title-bar capsules for craft installs running in the background. One capsule
// per backgrounded session, side by side to the left of the Gateway glyph.

import { useMemo } from "react";
import { Loader2 } from "lucide-react";
import { useShallow } from "zustand/react/shallow";
import { useTranslation } from "../../i18n/useTranslation";
import {
    craftInstallCapsuleSessions,
    useCraftInstallPromptStore,
    type CraftInstallSession,
} from "../../stores/craftInstallPromptStore";
import { installJobPct } from "../../lib/apps-api";
import { cn } from "../../lib/utils";
import { Tooltip } from "../common/Tooltip";
import { jobPhaseLabel } from "../common/CraftInstallPromptHost";

export function CraftInstallCapsule() {
    // Select the sessions map (stable ref) — NEVER return a fresh filtered
    // array from the zustand selector: useSyncExternalStore treats a new
    // snapshot identity as a store change and loops until React blows up
    // ("Maximum update depth exceeded" on title-bar mount).
    const allSessions = useCraftInstallPromptStore(useShallow((s) => s.sessions));
    const sessions = useMemo(
        () => craftInstallCapsuleSessions(allSessions),
        [allSessions],
    );
    if (sessions.length === 0) return null;

    // Same app installing for two files → show the file stem so capsules differ.
    const appCounts = new Map<string, number>();
    for (const s of sessions) {
        appCounts.set(s.info.appId, (appCounts.get(s.info.appId) ?? 0) + 1);
    }

    return (
        <div className="flex items-center gap-1">
            {sessions.map((session) => (
                <CraftInstallCapsuleItem
                    key={session.id}
                    session={session}
                    distinguishFile={(appCounts.get(session.info.appId) ?? 0) > 1}
                />
            ))}
        </div>
    );
}

function CraftInstallCapsuleItem({
    session,
    distinguishFile,
}: {
    session: CraftInstallSession;
    distinguishFile: boolean;
}) {
    const { t } = useTranslation();
    const reopen = useCraftInstallPromptStore((s) => s.reopen);
    const { installing, error, job, info } = session;
    const pct = job ? installJobPct(job) : null;
    const phase = error
        ? t("fileEditor.craftInstall.capsuleFailed")
        : jobPhaseLabel(job?.phase, t);
    const baseName = distinguishFile
        ? fileStem(info.fileName) || info.appName
        : info.appName;
    const label = pct !== null ? `${baseName} ${pct}%` : baseName;
    const tip = error
        ? error
        : t("fileEditor.craftInstall.capsuleTip", {
              app: info.appName,
              phase,
          });

    return (
        <Tooltip content={tip} position="bottom">
            <button
                type="button"
                onClick={() => reopen(session.id)}
                aria-label={tip}
                className={cn(
                    "inline-flex h-6 max-w-[9rem] items-center gap-1.5 rounded-full border px-2 text-[11px] tabular-nums transition-colors",
                    error
                        ? "border-danger-border/70 bg-danger-surface-hover text-danger-text hover:bg-danger-surface-hover/80"
                        : "border-border-divider bg-nav-surface text-text-secondary hover:bg-[var(--color-accent)]/10",
                )}
            >
                {installing && !error ? (
                    <Loader2 className="h-3 w-3 shrink-0 animate-spin" aria-hidden />
                ) : null}
                <span className="min-w-0 truncate">{label}</span>
                {installing && !error ? (
                    <span
                        className={cn(
                            "relative h-1 w-8 shrink-0 overflow-hidden rounded-full bg-border-divider",
                            pct === null && "animate-pulse",
                        )}
                        aria-hidden
                    >
                        <span
                            className="absolute inset-y-0 left-0 rounded-full bg-accent-strong transition-[width] duration-500 ease-out"
                            style={{ width: `${pct ?? 15}%` }}
                        />
                    </span>
                ) : null}
            </button>
        </Tooltip>
    );
}

function fileStem(name: string): string {
    const base = name.replace(/\\/g, "/").split("/").pop() ?? name;
    const i = base.lastIndexOf(".");
    return i > 0 ? base.slice(0, i) : base;
}
