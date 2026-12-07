/**
 * Phone-pairing QR card (方案③) — shared by Settings → My Profile and the
 * standalone "Connect to your phone" dialog.
 *
 * One implementation of the generate / countdown / refresh cycle: the dialog
 * is a shortcut to the very same card, so it must not fork the logic (a
 * second copy would drift the moment the QR payload or the expiry copy
 * changed).
 *
 * `PairingCardBody` renders the card's inner content (help copy, QR, expiry,
 * address, the generate button). The caller supplies the chrome: the
 * settings page wraps it in a `SettingsSection` / `SettingsBlock`, the
 * dialog wraps it in the same soft section body — so both surfaces look
 * identical.
 */
import { useState, useEffect, useCallback } from "react";
import { Smartphone } from "lucide-react";
import { createPairingQr, NoLanAddressError, type PairingQr } from "../../lib/pairing";
import { useTranslation } from "../../i18n/useTranslation";
import { log } from "../../lib/logger";

export function PairingCardBody({
  /**
   * Mint a code as soon as the card mounts. The dialog uses it (the user
   * opened it to scan, not to read a button); the settings page does not
   * (it is one section among many, and the button is the explicit action).
   */
  autoStart = false,
}: {
  autoStart?: boolean;
}) {
  const { t } = useTranslation();
  const [qr, setQr] = useState<PairingQr | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<"no-lan" | "failed" | null>(null);
  const [now, setNow] = useState(Date.now());

  // Tick once a second while a code is on screen, so the countdown and the
  // expiry state advance without a re-render driven from outside.
  useEffect(() => {
    if (!qr) return;
    const id = setInterval(() => setNow(Date.now()), 1000);
    return () => clearInterval(id);
  }, [qr]);

  const secsLeft = qr ? Math.max(0, Math.ceil((qr.expiresAt - now) / 1000)) : 0;
  const expired = qr != null && secsLeft <= 0;

  const generate = useCallback(async () => {
    setBusy(true);
    setError(null);
    try {
      setQr(await createPairingQr());
      setNow(Date.now());
    } catch (err) {
      setQr(null);
      if (err instanceof NoLanAddressError) {
        setError("no-lan");
      } else {
        setError("failed");
        log.warn("[PairingCard] generate failed:", err);
      }
    } finally {
      setBusy(false);
    }
  }, []);

  // `generate` is stable (empty deps) — the effect runs once.
  useEffect(() => {
    if (!autoStart) return;
    void generate();
  }, [autoStart, generate]);

  return (
    <>
      <p className="text-xs text-text-tertiary">{t("settings.pairingHelp")}</p>
      <div className="mt-3 flex flex-col items-center gap-3">
        {qr && !expired ? (
          <>
            <img
              src={qr.dataUrl}
              alt={t("settings.pairingTitle")}
              className="h-52 w-52 rounded bg-white p-2"
            />
            <p className="text-xs text-text-secondary">
              {t("settings.pairingExpires", { secs: secsLeft })}
            </p>
            <p className="break-all text-center text-10 text-text-tertiary">
              {t("settings.pairingAddress", { url: qr.baseUrl })}
            </p>
          </>
        ) : qr && expired ? (
          <p className="text-xs text-danger-icon">{t("settings.pairingExpired")}</p>
        ) : error === "no-lan" ? (
          <p className="text-center text-xs text-danger-icon">{t("settings.pairingNoLan")}</p>
        ) : error === "failed" ? (
          <p className="text-xs text-danger-icon">{t("settings.pairingFailed")}</p>
        ) : null}

        <button
          type="button"
          onClick={() => void generate()}
          disabled={busy}
          className="flex items-center justify-center gap-1.5 rounded btn-solid px-3 py-1.5 text-xs font-medium disabled:opacity-50"
        >
          <Smartphone size={14} />
          {qr ? t("settings.pairingRefresh") : t("settings.pairingGenerate")}
        </button>
      </div>
    </>
  );
}
