/**
 * An upgraded shell has a fresh origin and therefore an empty localStorage,
 * while the account record still carries the language the user chose. The
 * account copy is the authority; the stored one only covers the login screen.
 */

import { describe, it, expect, beforeEach } from "vitest";
import i18n, { adoptAccountLanguage } from "./index";
import { prefKey } from "../lib/prefsScope";

/** The language switch is a promise i18next resolves off the stack. */
const settle = () => new Promise((resolve) => setTimeout(resolve, 0));

beforeEach(async () => {
    adoptAccountLanguage(null);
    await i18n.changeLanguage("zh-CN");
    // A fresh origin: nothing stored yet for this account.
    localStorage.clear();
});

describe("adoptAccountLanguage", () => {
    it("takes the account's language when this origin has stored none", async () => {
        adoptAccountLanguage("en");
        await settle();
        expect(i18n.language).toBe("en");
    });

    it("beats a stored language the account disagrees with", async () => {
        // A stale per-origin copy (another account, an older session) must not
        // outrank the record the profile row is showing.
        localStorage.setItem(prefKey("i18nextLng"), "ja");
        adoptAccountLanguage("en");
        await settle();
        expect(i18n.language).toBe("en");
    });

    it("lets the login screen fall back to what this machine last showed", async () => {
        adoptAccountLanguage("en");
        await settle();
        adoptAccountLanguage(null);
        await settle();
        expect(i18n.language).toBe("en"); // the stored copy, not navigator
    });

    it("ignores a language the shell cannot render", async () => {
        adoptAccountLanguage("en");
        await settle();
        adoptAccountLanguage("fr");
        await settle();
        expect(i18n.language).toBe("en");
    });
});
