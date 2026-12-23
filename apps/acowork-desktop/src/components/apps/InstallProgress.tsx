/**
 * One install job's progress: a real byte bar while the package downloads,
 * an indeterminate one for the steps behind it (unpack / verify / spawn take
 * however long the package and the disk need, and no honest percentage
 * exists for them).
 *
 * Lives in its own module because three surfaces mount it — the left list,
 * the detail pane and the Apps-home recommended tiles — and a second copy
 * would start disagreeing about what "13 %" means.
 */
import { Loader2 } from "lucide-react";
import { cn } from "../../lib/utils";
import { useTranslation } from "../../i18n/useTranslation";
import {
    installErrorText,
    installJobActive,
    installJobPct,
    type InstallJobDto,
} from "../../lib/apps-api";

/**
 * The fields the bar reads — an app install and a Gateway update both carry
 * them (`updatesApi.CoreApplyJob`), which is the point: one component, one
 * meaning of "Downloading 42 %".
 */
export type ProgressJob = Pick<
    InstallJobDto,
    "phase" | "received_bytes" | "total_bytes" | "error_code" | "error"
>;

export function InstallProgress({ job }: { job: ProgressJob }) {
    const { t } = useTranslation();
    // A settled job has no progress left to draw. A failed one states its reason —
    // the spinner used to keep turning at 100 % after a package was rejected — and
    // a finished one draws nothing, because the surface reloads and shows the app.
    if (!installJobActive(job)) {
        if (job.phase !== "failed") return null;
        return (
            <p role="alert" className="text-11 text-danger-icon">
                {installErrorText(job.error_code, job.error)}
            </p>
        );
    }
    const pct = installJobPct(job);
    const label =
        job.phase === "download"
            ? t("extensions.downloading")
            : job.phase === "verify"
              ? t("extensions.verifying")
              : t("extensions.installing");
    return (
        <div role="status" aria-live="polite" className="w-full">
            <div className="flex items-center justify-between gap-2 text-11 text-text-tertiary">
                <span className="inline-flex items-center gap-1">
                    <Loader2 className="h-3 w-3 animate-spin" aria-hidden="true" />
                    {label}
                </span>
                {pct !== null && <span className="tabular-nums">{pct}%</span>}
            </div>
            {/* Unknown size (no Content-Length yet) is 0 %, not "full": an
                empty track pulsing is honest, a full bar reads as finished. */}
            <div
                className={cn(
                    "mt-1 h-1 w-full overflow-hidden rounded-full bg-nav-surface",
                    pct === null && "animate-pulse",
                )}
            >
                <div
                    className="h-full rounded-full bg-accent-strong transition-[width] duration-500 ease-out"
                    style={{ width: `${pct ?? 0}%` }}
                />
            </div>
        </div>
    );
}