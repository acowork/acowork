/**
 * GroupPanelCard — the group's 多 Bot 协作 switch, soft round hint and
 * collaboration rules (ADR-138 D4 / D6).
 *
 * Pins the wiring, not the pixels — the same contract as GroupRouteCard:
 *   - opening the card GETs `chat-sessions/{id}/panel` and mirrors the switch,
 *     the hint, the rules and the server's `editable` answer (the card must
 *     not re-derive the governance rule);
 *   - flipping the switch PUTs the whole value with the stored hint and rules;
 *   - the rules and the hint save only on the explicit save, blank rules go as
 *     `null`, and an unparsable hint goes as 0 ("use the default");
 *   - a refused write reloads the truth instead of claiming a change landed;
 *   - `editable: false` disables the controls (read is open to every member,
 *     write is owner-or-admin);
 *   - an over-long draft cannot be saved.
 */
import { describe, it, expect, vi, beforeEach } from "vitest";
import { render, screen, fireEvent, waitFor } from "@testing-library/react";

vi.mock("../../lib/config", () => ({ getGatewayUrl: () => "http://gw.test" }));
// `t` echoes the key so the assertions read against the i18n vocabulary.
vi.mock("../../i18n/useTranslation", () => ({
  useTranslation: () => ({ t: (key: string) => key }),
}));
const showToast = vi.hoisted(() => vi.fn());
vi.mock("../common/ToastProvider", () => ({ showToast }));

import { GroupPanelCard } from "./GroupPanelCard";
import { useAuthStore } from "../../stores/authStore";

function jsonResponse(body: unknown, ok = true, status = 200) {
  return { ok, status, json: async () => body } as unknown as Response;
}

const URL_S1 = "http://gw.test/api/chat-sessions/s1/panel";

function settings(over: Record<string, unknown> = {}) {
  return {
    panel_enabled: false,
    panel_rounds_hint: 4,
    panel_prompt: null,
    default_rounds_hint: 4,
    prompt_max_chars: 2000,
    editable: true,
    ...over,
  };
}

beforeEach(() => {
  showToast.mockReset();
  useAuthStore.setState({ accessToken: "token" } as never);
});

describe("GroupPanelCard", () => {
  it("reads the switch and flips it whole-value", async () => {
    const fetchMock = vi
      .fn()
      .mockResolvedValueOnce(jsonResponse(settings()))
      .mockResolvedValueOnce(jsonResponse(settings({ panel_enabled: true })));
    vi.stubGlobal("fetch", fetchMock);

    render(<GroupPanelCard sessionId="s1" />);

    const toggle = (await screen.findByTestId("group-panel-switch")) as HTMLInputElement;
    expect(fetchMock.mock.calls[0][0]).toBe(URL_S1);
    expect(fetchMock.mock.calls[0][1].headers.Authorization).toBe("Bearer token");
    await waitFor(() => expect(toggle.checked).toBe(false));
    expect(screen.getByTestId("group-panel-state").textContent).toBe("groupPanel.stateOff");
    // Off: the hint and the rules are not even shown — they do nothing.
    expect(screen.queryByTestId("group-panel-rounds")).toBeNull();

    fireEvent.click(toggle);

    await waitFor(() => expect(fetchMock).toHaveBeenCalledTimes(2));
    const [url, init] = fetchMock.mock.calls[1]!;
    expect(url).toBe(URL_S1);
    expect(init.method).toBe("PUT");
    // Whole-value replace: the stored hint and rules ride along with the switch.
    expect(JSON.parse(init.body)).toEqual({
      panel_enabled: true,
      panel_rounds_hint: 4,
      panel_prompt: null,
    });
    await waitFor(() => expect(toggle.checked).toBe(true));
    expect(showToast).toHaveBeenCalledWith(expect.objectContaining({ type: "success" }));
    expect(screen.getByTestId("group-panel-state").textContent).toBe("groupPanel.stateOn");
    // On: the hint and the rules appear.
    expect(screen.getByTestId("group-panel-rounds")).toBeTruthy();
    expect(screen.getByTestId("group-panel-prompt")).toBeTruthy();
  });

  it("saves edited rules and hint only on save, blank rules as null", async () => {
    const fetchMock = vi
      .fn()
      .mockResolvedValueOnce(jsonResponse(settings({ panel_enabled: true })))
      // The save.
      .mockResolvedValueOnce(
        jsonResponse(settings({ panel_enabled: true, panel_rounds_hint: 6, panel_prompt: "先给结论再给分歧" })),
      )
      // "Restore default" clears the rules — as an explicit null.
      .mockResolvedValueOnce(jsonResponse(settings({ panel_enabled: true, panel_rounds_hint: 6 })));
    vi.stubGlobal("fetch", fetchMock);

    render(<GroupPanelCard sessionId="s1" />);
    const prompt = (await screen.findByTestId("group-panel-prompt")) as HTMLTextAreaElement;
    await waitFor(() => expect(prompt.value).toBe(""));
    expect(screen.queryByTestId("group-panel-save")).toBeNull();

    fireEvent.change(prompt, { target: { value: "  先给结论再给分歧  " } });
    fireEvent.change(screen.getByTestId("group-panel-rounds"), { target: { value: "6" } });
    fireEvent.click(screen.getByTestId("group-panel-save"));
    await waitFor(() => expect(fetchMock).toHaveBeenCalledTimes(2));
    expect(JSON.parse(fetchMock.mock.calls[1]![1].body)).toEqual({
      panel_enabled: true,
      panel_rounds_hint: 6,
      panel_prompt: "先给结论再给分歧",
    });
    await waitFor(() => expect(prompt.value).toBe("先给结论再给分歧"));

    fireEvent.click(screen.getByTestId("group-panel-restore"));
    await waitFor(() => expect(fetchMock).toHaveBeenCalledTimes(3));
    expect(JSON.parse(fetchMock.mock.calls[2]![1].body)).toEqual({
      panel_enabled: true,
      panel_rounds_hint: 6,
      panel_prompt: null,
    });
  });

  it("refuses to save an over-long draft", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn().mockResolvedValue(jsonResponse(settings({ panel_enabled: true }))),
    );
    render(<GroupPanelCard sessionId="s1" />);
    const prompt = (await screen.findByTestId("group-panel-prompt")) as HTMLTextAreaElement;
    await waitFor(() => expect(prompt.value).toBe(""));
    fireEvent.change(prompt, { target: { value: "长".repeat(2001) } });
    expect(screen.getByText("groupPanel.tooLong")).toBeTruthy();
    expect(screen.queryByTestId("group-panel-save")).toBeNull();
  });

  it("snaps back to the stored value when the write is refused", async () => {
    const fetchMock = vi
      .fn()
      .mockResolvedValueOnce(jsonResponse(settings()))
      // The PUT is refused (403): a plain member racing an owner change.
      .mockResolvedValueOnce(jsonResponse({}, false, 403))
      // The reload that follows re-reads the truth.
      .mockResolvedValueOnce(jsonResponse(settings()));
    vi.stubGlobal("fetch", fetchMock);

    render(<GroupPanelCard sessionId="s1" />);
    const toggle = (await screen.findByTestId("group-panel-switch")) as HTMLInputElement;
    await waitFor(() => expect(toggle.disabled).toBe(false));
    fireEvent.click(toggle);

    await waitFor(() =>
      expect(showToast).toHaveBeenCalledWith(expect.objectContaining({ type: "error" })),
    );
    await waitFor(() => expect(toggle.checked).toBe(false));
    await waitFor(() => expect(toggle.disabled).toBe(false));
  });

  it("disables the controls for a member the server says cannot edit", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn().mockResolvedValue(
        jsonResponse(settings({ panel_enabled: true, panel_prompt: "规则", editable: false })),
      ),
    );

    render(<GroupPanelCard sessionId="s1" />);
    const toggle = (await screen.findByTestId("group-panel-switch")) as HTMLInputElement;
    await waitFor(() => expect(toggle.checked).toBe(true));
    expect(toggle.disabled).toBe(true);
    // Read-only members still see the settings — they are rendered, not hidden.
    const prompt = screen.getByTestId("group-panel-prompt") as HTMLTextAreaElement;
    expect(prompt.value).toBe("规则");
    expect(prompt.disabled).toBe(true);
    expect(screen.getByText("groupPanel.readOnlyHint")).toBeTruthy();
  });
});
