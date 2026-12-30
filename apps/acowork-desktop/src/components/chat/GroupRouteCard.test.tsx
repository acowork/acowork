/**
 * GroupRouteCard — the group's auto-route switch and routing notes (ADR-137
 * D1 / D3).
 *
 * Pins the wiring, not the pixels:
 *   - opening the card GETs `chat-sessions/{id}/route` and mirrors the
 *     switch, the notes and the server's `editable` answer (the store owns
 *     the governance rule; the card must not re-derive it);
 *   - flipping the switch PUTs the whole value with the stored notes;
 *   - the notes save only on the explicit save, blank goes as `null`;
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

import { GroupRouteCard } from "./GroupRouteCard";
import { useAuthStore } from "../../stores/authStore";

function jsonResponse(body: unknown, ok = true, status = 200) {
  return { ok, status, json: async () => body } as unknown as Response;
}

const URL_S1 = "http://gw.test/api/chat-sessions/s1/route";
const DEFAULT_PROMPT = "You are the group's routing judge.";

beforeEach(() => {
  showToast.mockReset();
  useAuthStore.setState({ accessToken: "token" } as never);
});

describe("GroupRouteCard", () => {
  it("reads the switch and the notes, and flips the switch whole-value", async () => {
    const fetchMock = vi
      .fn()
      .mockResolvedValueOnce(
        jsonResponse({ auto_route: false, route_prompt: "数据问题找分析师", default_prompt: DEFAULT_PROMPT, editable: true }),
      )
      .mockResolvedValueOnce(
        jsonResponse({ auto_route: true, route_prompt: "数据问题找分析师", default_prompt: DEFAULT_PROMPT, editable: true }),
      );
    vi.stubGlobal("fetch", fetchMock);

    render(<GroupRouteCard sessionId="s1" />);

    const toggle = (await screen.findByTestId("group-route-switch")) as HTMLInputElement;
    expect(fetchMock.mock.calls[0][0]).toBe(URL_S1);
    expect(fetchMock.mock.calls[0][1].headers.Authorization).toBe("Bearer token");
    await waitFor(() => expect(toggle.checked).toBe(false));
    expect(screen.getByTestId("group-route-state").textContent).toBe("groupRoute.stateOff");

    fireEvent.click(toggle);

    await waitFor(() => expect(fetchMock).toHaveBeenCalledTimes(2));
    const [url, init] = fetchMock.mock.calls[1]!;
    expect(url).toBe(URL_S1);
    expect(init.method).toBe("PUT");
    // Whole-value replace: the stored notes ride along with the switch.
    expect(JSON.parse(init.body)).toEqual({ auto_route: true, route_prompt: "数据问题找分析师" });
    await waitFor(() => expect(toggle.checked).toBe(true));
    expect(showToast).toHaveBeenCalledWith(expect.objectContaining({ type: "success" }));
  });

  it("saves edited notes only on save, and blank as null", async () => {
    const fetchMock = vi
      .fn()
      .mockResolvedValueOnce(
        jsonResponse({ auto_route: true, route_prompt: null, default_prompt: DEFAULT_PROMPT, editable: true }),
      )
      .mockResolvedValueOnce(
        jsonResponse({ auto_route: true, route_prompt: "数据问题找分析师", default_prompt: DEFAULT_PROMPT, editable: true }),
      )
      .mockResolvedValueOnce(
        jsonResponse({ auto_route: true, route_prompt: null, default_prompt: DEFAULT_PROMPT, editable: true }),
      );
    vi.stubGlobal("fetch", fetchMock);

    render(<GroupRouteCard sessionId="s1" />);
    const notes = (await screen.findByTestId("group-route-prompt")) as HTMLTextAreaElement;
    await waitFor(() => expect(notes.value).toBe(""));
    // Nothing dirty, nothing to save.
    expect(screen.queryByTestId("group-route-save")).toBeNull();

    fireEvent.change(notes, { target: { value: "  数据问题找分析师  " } });
    fireEvent.click(screen.getByTestId("group-route-save"));
    await waitFor(() => expect(fetchMock).toHaveBeenCalledTimes(2));
    expect(JSON.parse(fetchMock.mock.calls[1]![1].body)).toEqual({
      auto_route: true,
      route_prompt: "数据问题找分析师",
    });
    await waitFor(() => expect(notes.value).toBe("数据问题找分析师"));

    // "Restore default" clears the custom notes — as an explicit null.
    fireEvent.click(screen.getByTestId("group-route-restore"));
    await waitFor(() => expect(fetchMock).toHaveBeenCalledTimes(3));
    expect(JSON.parse(fetchMock.mock.calls[2]![1].body)).toEqual({
      auto_route: true,
      route_prompt: null,
    });
  });

  it("refuses to save an over-long draft", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn().mockResolvedValue(
        jsonResponse({ auto_route: true, route_prompt: null, default_prompt: DEFAULT_PROMPT, editable: true }),
      ),
    );
    render(<GroupRouteCard sessionId="s1" />);
    const notes = (await screen.findByTestId("group-route-prompt")) as HTMLTextAreaElement;
    await waitFor(() => expect(notes.value).toBe(""));
    fireEvent.change(notes, { target: { value: "x".repeat(2001) } });
    expect(screen.getByText("groupRoute.tooLong")).toBeTruthy();
    expect(screen.queryByTestId("group-route-save")).toBeNull();
  });

  it("snaps back to the stored value when the write is refused", async () => {
    const fetchMock = vi
      .fn()
      .mockResolvedValueOnce(
        jsonResponse({ auto_route: false, route_prompt: null, default_prompt: DEFAULT_PROMPT, editable: true }),
      )
      // The PUT is refused (403): a plain member racing an owner change.
      .mockResolvedValueOnce(jsonResponse({}, false, 403))
      // The reload that follows re-reads the truth.
      .mockResolvedValueOnce(
        jsonResponse({ auto_route: false, route_prompt: null, default_prompt: DEFAULT_PROMPT, editable: true }),
      );
    vi.stubGlobal("fetch", fetchMock);

    render(<GroupRouteCard sessionId="s1" />);
    const toggle = (await screen.findByTestId("group-route-switch")) as HTMLInputElement;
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
        jsonResponse({ auto_route: true, route_prompt: "notes", default_prompt: DEFAULT_PROMPT, editable: false }),
      ),
    );

    render(<GroupRouteCard sessionId="s1" />);
    const toggle = (await screen.findByTestId("group-route-switch")) as HTMLInputElement;
    await waitFor(() => expect(toggle.checked).toBe(true));
    expect(toggle.disabled).toBe(true);
    // Read-only members still see the settings — the notes are rendered, not hidden.
    const notes = screen.getByTestId("group-route-prompt") as HTMLTextAreaElement;
    expect(notes.value).toBe("notes");
    expect(notes.disabled).toBe(true);
    expect(screen.getByText("groupRoute.readOnlyHint")).toBeTruthy();
  });
});
