// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/svelte";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const { preview, getSettings, updateSettings, listReleaseNotes, openRepository, openWebsite, platform, quicklook } = vi.hoisted(() => ({
  preview: {
    phase: "idle",
    progress: null as number | null,
    errorSource: null as null | "download" | "install" | "relaunch",
    displayStatus: null as null | "current" | "available" | "skipped",
    lastUpdateCheck: null as string | null,
    hasUpdate: true,
  },
  updateSettings: vi.fn(async (settings) => settings),
  getSettings: vi.fn(),
  listReleaseNotes: vi.fn(async () => ({ hasMore: false, releases: [{
    version: "0.7.3", publishedAt: "2026-08-30T00:00:00Z", notes: "Changes", notesHtml: null, isLatest: true,
  }] })),
  openRepository: vi.fn(),
  openWebsite: vi.fn(),
  platform: { value: "windows" as "windows" | "macos" },
  quicklook: { value: { provider: "unavailable", reason: "not_installed", version: null } as {
    provider: "macos_quicklook" | "quicklook" | "unavailable";
    reason: null | "not_installed" | "unsupported_install" | "elevated" | "detection_failed";
    version: string | null;
  } },
}));

vi.mock("./api", () => ({
  getSettings,
  updateSettings, applyTheme: vi.fn(), previewTheme: vi.fn(),
  openFilePreviewSettings: vi.fn(), openQuicklookInstallPage: vi.fn(), openLogDir: vi.fn(), openRepository, openWebsite,
}));
vi.mock("$lib/history/api", () => ({
  clearHistory: vi.fn(),
  getPreviewCapability: async () => quicklook.value,
}));
vi.mock("$lib/onboarding/api", () => ({
  getAutoPastePermissionStatus: vi.fn(async () => ({ status: "ready", app_location: "applications", app_path: "/Applications/ClipClop.app" })),
  openAutoPasteSettings: vi.fn(), revealCurrentApp: vi.fn(),
  shouldRestartAfterPermissionCheck: vi.fn(() => false),
}));
vi.mock("./shortcuts", async (importOriginal) => ({
  ...await importOriginal<typeof import("./shortcuts")>(),
  currentPlatform: () => platform.value,
}));
vi.mock("$lib/updater/api", () => ({
  DEVELOPMENT_VERSION: "0.0.0-dev",
  listReleaseNotes,
  openLatestRelease: vi.fn(),
}));
vi.mock("$lib/updater/store.svelte", () => ({
  updateStore: {
    get appVersion() { return "0.7.2"; },
    get update() { return preview.hasUpdate ? { version: "0.7.3", currentVersion: "0.7.2", date: null, notes: "" } : null; },
    get phase() { return preview.phase; },
    get progress() { return preview.progress; },
    get busy() { return preview.phase === "downloading" || preview.phase === "installing"; },
    get errorSource() { return preview.errorSource; },
    get displayStatus() { return preview.displayStatus; },
    get skippedVersion() { return null; },
    hydrate: vi.fn(), check: vi.fn(), download: vi.fn(), cancel: vi.fn(),
    install: vi.fn(), skip: vi.fn(), retry: vi.fn(),
  },
}));

import { clearHistory } from "$lib/history/api";
import { previewTheme } from "./api";
import SettingsView from "./SettingsView.svelte";

const settings = () => ({
  retention_days: 30, history_limit: 1000, move_used_to_top: true,
  restore_browse_position: true, preserve_search_conditions: true,
  trim_whitespace: false, file_preview_enabled: false, launch_at_login: false,
  hotkey: "Control+Shift+V", theme: "system", language: "en",
  tray_click_action: "recent", check_updates: true, last_update_check: preview.lastUpdateCheck,
  skipped_update_version: null,
});

beforeEach(() => getSettings.mockImplementation(async () => settings()));

afterEach(() => {
  platform.value = "windows";
  quicklook.value = { provider: "unavailable", reason: "not_installed", version: null };
  cleanup();
});

it("provides a non-interactive drag region in the settings header", () => {
  const { container } = render(SettingsView, { props: { onclose() {}, oncleared() {}, onquickstart() {} } });
  expect(container.querySelector(".settings-header [data-tauri-drag-region]")).toBeTruthy();
  expect(container.querySelector("button[data-tauri-drag-region]")).toBeNull();
});

it("saves changes immediately without a save button", async () => {
  updateSettings.mockClear();
  render(SettingsView, { props: { onclose() {}, oncleared() {}, onquickstart() {} } });
  await waitFor(() => expect(screen.getByRole("heading", { name: "General" })).toBeTruthy());
  await fireEvent.click(screen.getByRole("switch", { name: "Launch at login" }));
  await waitFor(() => expect(updateSettings).toHaveBeenCalledTimes(1));
  expect(screen.queryByRole("button", { name: "Save" })).toBeNull();
});

it("confirms demo entry with Cancel focused", async () => {
  const onenterdemo = vi.fn(async () => {});
  render(SettingsView, { props: { onclose() {}, oncleared() {}, onquickstart() {}, onenterdemo } });
  await fireEvent.click(await screen.findByRole("button", { name: "Enter…" }));
  const cancel = await screen.findByRole("button", { name: "Cancel" });
  await waitFor(() => expect(document.activeElement).toBe(cancel));
  await fireEvent.click(screen.getByRole("button", { name: "Enter" }));
  await waitFor(() => expect(onenterdemo).toHaveBeenCalledTimes(1));
});

it("keeps release notes mounted while switching categories", async () => {
  listReleaseNotes.mockClear();
  render(SettingsView, { props: { initialTab: "updates", onclose() {}, oncleared() {}, onquickstart() {} } });
  await waitFor(() => expect(screen.getByText("Changes")).toBeTruthy());
  await fireEvent.click(screen.getByRole("tab", { name: "General" }));
  await fireEvent.click(screen.getByRole("tab", { name: "Software Update" }));
  await waitFor(() => expect(screen.getByText("Changes")).toBeTruthy());
  expect(listReleaseNotes).toHaveBeenCalledTimes(1);
});

it("refreshes release notes when checking for updates", async () => {
  listReleaseNotes.mockClear();
  render(SettingsView, { props: { initialTab: "updates", onclose() {}, oncleared() {}, onquickstart() {} } });
  await waitFor(() => expect(listReleaseNotes).toHaveBeenCalledTimes(1));
  await fireEvent.click(screen.getByRole("button", { name: "Check for updates" }));
  await waitFor(() => expect(listReleaseNotes).toHaveBeenCalledTimes(2));
});

it("rolls editable settings back when saving fails", async () => {
  updateSettings.mockRejectedValueOnce(new Error("disk full"));
  render(SettingsView, { props: { onclose() {}, oncleared() {}, onquickstart() {} } });
  const launch = await screen.findByRole("switch", { name: "Launch at login" }) as HTMLInputElement;
  await fireEvent.click(launch);
  await waitFor(() => expect(updateSettings).toHaveBeenCalled());
  await waitFor(() => expect((screen.getByRole("switch", { name: "Launch at login" }) as HTMLInputElement).checked).toBe(false));
  expect(screen.getByText(/Could not save/)).toBeTruthy();
});

it("shows the global shortcut as reference-only", async () => {
  render(SettingsView, { props: { initialTab: "shortcuts", onclose() {}, oncleared() {}, onquickstart() {} } });
  await screen.findByRole("heading", { name: "Shortcuts" });
  expect(screen.getByLabelText("Current shortcut: Control plus Shift plus V")).toBeTruthy();
  expect(screen.queryByRole("button", { name: "Change" })).toBeNull();
  expect(screen.queryByRole("button", { name: "Restore default" })).toBeNull();
});

it("renders the platform-specific preview entry", async () => {
  render(SettingsView, { props: { onclose() {}, oncleared() {}, onquickstart() {} } });
  expect(await screen.findByText("System preview")).toBeTruthy();
  expect(await screen.findByRole("button", { name: "Install QuickLook" })).toBeTruthy();
  expect(screen.queryByRole("tab", { name: "Permissions & System Access" })).toBeNull();
  cleanup();
  platform.value = "macos";
  render(SettingsView, { props: { onclose() {}, oncleared() {}, onquickstart() {} } });
  await screen.findByRole("heading", { name: "General" });
  expect(document.querySelector('.settings-content[data-state="active"]')?.textContent).not.toContain("Automatic paste");
  await fireEvent.click(screen.getByRole("tab", { name: "Permissions" }));
  expect(await screen.findByRole("button", { name: "Ready" })).toBeTruthy();
  expect(screen.getByRole("button", { name: "Open Settings" })).toBeTruthy();
  expect(screen.queryByText("System preview")).toBeNull();
  expect(screen.queryByRole("button", { name: "Install QuickLook" })).toBeNull();
});

it("normalizes a Windows permissions deep link to General", async () => {
  render(SettingsView, { props: { initialTab: "permissions", focusPermission: true, onclose() {}, oncleared() {}, onquickstart() {} } });
  expect(await screen.findByRole("heading", { name: "General" })).toBeTruthy();
  expect(screen.queryByRole("tab", { name: "Permissions" })).toBeNull();
});

it("waits for settings and permission detection before focusing a deep link", async () => {
  platform.value = "macos";
  let resolveSettings!: (value: ReturnType<typeof settings>) => void;
  getSettings.mockReturnValueOnce(new Promise((resolve) => { resolveSettings = resolve; }));
  render(SettingsView, { props: { initialTab: "permissions", focusPermission: true, onclose() {}, oncleared() {}, onquickstart() {} } });
  expect(screen.getAllByText("Loading settings…").length).toBeGreaterThan(0);
  resolveSettings(settings());
  const ready = await screen.findByRole("button", { name: "Ready" });
  await waitFor(() => expect(document.activeElement).toBe(ready));
});

it("responds to a permissions request after settings is already mounted", async () => {
  platform.value = "macos";
  const view = render(SettingsView, { props: { onclose() {}, oncleared() {}, onquickstart() {} } });
  await screen.findByRole("heading", { name: "General" });
  await view.rerender({ initialTab: "permissions", focusPermission: true, onclose() {}, oncleared() {}, onquickstart() {} });
  expect(await screen.findByRole("heading", { name: "Permissions & System Access" })).toBeTruthy();
  await waitFor(() => expect(document.activeElement).toBe(screen.getByRole("button", { name: "Ready" })));
});

it("separates QuickLook status labels from recovery actions", async () => {
  quicklook.value = { provider: "quicklook", reason: null, version: "4.5.0.0" };
  render(SettingsView, { props: { onclose() {}, oncleared() {}, onquickstart() {} } });
  expect(await screen.findByText("QuickLook 4.5.0.0")).toBeTruthy();
  expect(screen.getByText("Available")).toBeTruthy();
  expect(screen.queryByRole("button", { name: "Available" })).toBeNull();

  cleanup();
  quicklook.value = { provider: "unavailable", reason: "unsupported_install", version: null };
  render(SettingsView, { props: { onclose() {}, oncleared() {}, onquickstart() {} } });
  expect(await screen.findByRole("button", { name: "Install desktop version" })).toBeTruthy();

  cleanup();
  quicklook.value = { provider: "unavailable", reason: "detection_failed", version: null };
  render(SettingsView, { props: { onclose() {}, oncleared() {}, onquickstart() {} } });
  expect(await screen.findByRole("button", { name: "Check again" })).toBeTruthy();
});

it("opens the repository from the GitHub icon", async () => {
  openRepository.mockClear();
  render(SettingsView, { props: { initialTab: "about", onclose() {}, oncleared() {}, onquickstart() {} } });
  await fireEvent.click(await screen.findByRole("button", { name: "View ClipClop on GitHub" }));
  expect(openRepository).toHaveBeenCalledOnce();
});

it("opens the ClipClop website from About", async () => {
  openWebsite.mockClear();
  render(SettingsView, { props: { initialTab: "about", onclose() {}, oncleared() {}, onquickstart() {} } });
  await fireEvent.click(await screen.findByRole("button", { name: "clipclop.io" }));
  expect(openWebsite).toHaveBeenCalledOnce();
});

it("does not show a save button on the About category", async () => {
  render(SettingsView, { props: { initialTab: "about", onclose() {}, oncleared() {}, onquickstart() {} } });
  await screen.findByText("ClipClop");
  expect(screen.queryByRole("button", { name: "Save" })).toBeNull();
});

async function show(
  phase: string,
  { progress = null, errorSource = null, displayStatus = null, lastUpdateCheck = null, hasUpdate = true }: {
    progress?: number | null;
    errorSource?: null | "download" | "install" | "relaunch";
    displayStatus?: null | "current" | "available" | "skipped";
    lastUpdateCheck?: string | null;
    hasUpdate?: boolean;
  } = {},
) {
  preview.phase = phase;
  preview.progress = progress;
  preview.errorSource = errorSource;
  preview.displayStatus = displayStatus;
  preview.lastUpdateCheck = lastUpdateCheck;
  preview.hasUpdate = hasUpdate;
  const view = render(SettingsView, { props: { initialTab: "updates", onclose() {}, oncleared() {}, onquickstart() {} } });
  await waitFor(() => expect(screen.getByRole("heading", { name: "Software Update" })).toBeTruthy());
  expect(view.container.querySelectorAll(".update-rail")).toHaveLength(1);
}

describe("software update status rail", () => {
  it("shows the persisted check time after updater state resets", async () => {
    await show("idle", { lastUpdateCheck: "2026-08-30T14:32:00+08:00", hasUpdate: false });
    expect(screen.getAllByText(/Last checked:/).length).toBeGreaterThan(0);
    expect(screen.queryByText("Not checked yet")).toBeNull();
  });

  it("uses an honest placeholder before the first check", async () => {
    await show("idle", { hasUpdate: false });
    expect(screen.getAllByText("Waiting for first check").length).toBeGreaterThan(0);
  });

  it("shows skip and download when an update is available", async () => {
    await show("idle");
    expect(screen.getByRole("button", { name: "Skip this version" })).toBeTruthy();
    expect(screen.getByRole("button", { name: "Download" })).toBeTruthy();
  });

  it("shows progress and only cancel while downloading", async () => {
    await show("downloading", { progress: 42 });
    expect(screen.getByRole("progressbar").getAttribute("aria-valuetext")).toBe("42%");
    expect(screen.getByRole("button", { name: "Cancel" })).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Skip this version" })).toBeNull();
  });

  it("keeps skip beside install after download", async () => {
    await show("downloaded", { progress: 100 });
    expect(screen.getByRole("button", { name: "Skip this version" })).toBeTruthy();
    expect(screen.getByRole("button", { name: "Install and restart" })).toBeTruthy();
  });

  it("only offers restart after a relaunch failure", async () => {
    await show("error", { errorSource: "relaunch" });
    expect(screen.getByText("Could not restart")).toBeTruthy();
    expect(screen.getByRole("button", { name: "Restart" })).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Skip this version" })).toBeNull();
  });

  it("shows the last check time when current", async () => {
    await show("current", { lastUpdateCheck: "2026-08-30T14:32:00+08:00" });
    expect(screen.getAllByText("You're on the latest version").length).toBeGreaterThan(0);
    expect(screen.getAllByText(/Last checked:/).length).toBeGreaterThan(0);
  });

  it("keeps the confirmed status while checking and disables refresh", async () => {
    await show("checking", { displayStatus: "current" });
    expect(screen.getAllByText("You're on the latest version").length).toBeGreaterThan(0);
    expect(screen.getByText("Checking for updates…")).toBeTruthy();
    expect(screen.getByRole("button", { name: "Check for updates" }).hasAttribute("disabled")).toBe(true);
  });

  it("supports downloading with unknown progress", async () => {
    await show("downloading");
    expect(screen.getByRole("progressbar").getAttribute("aria-valuetext")).toBe("Downloading update…");
    expect(screen.getByRole("button", { name: "Cancel" })).toBeTruthy();
  });

  for (const [source, title, detail] of [
    ["download", "Download failed", "Check your network connection"],
    ["install", "Installation failed", "The downloaded package is still available"],
  ] as const) {
    it(`shows recovery actions and limits danger styling for ${source} errors`, async () => {
      await show("error", { errorSource: source });
      const heading = screen.getByText(title);
      const explanation = screen.getByText(detail);
      expect(heading.classList.contains("error")).toBe(true);
      expect(explanation.classList.contains("error")).toBe(false);
      expect(screen.getByRole("button", { name: "Skip this version" })).toBeTruthy();
      expect(screen.getByRole("button", { name: "Retry" })).toBeTruthy();
    });
  }
});

it("keeps clear failures in the modal for retry and restores focus after cancel", async () => {
  vi.mocked(clearHistory).mockRejectedValueOnce(new Error("disk busy")).mockResolvedValueOnce(1);
  const oncleared = vi.fn();
  render(SettingsView, { props: { initialTab: "history", onclose() {}, oncleared, onquickstart() {} } });
  const trigger = await screen.findByRole("button", { name: "Clear unfavorited history" });
  await fireEvent.click(trigger);
  await waitFor(() => expect(document.activeElement).toBe(screen.getByRole("button", { name: "Cancel" })));
  await fireEvent.click(screen.getByRole("button", { name: "Clear" }));
  await screen.findByRole("alert");
  expect(screen.getByRole("alertdialog")).toBeTruthy();
  expect(oncleared).not.toHaveBeenCalled();
  await fireEvent.click(screen.getByRole("button", { name: "Clear" }));
  await waitFor(() => expect(oncleared).toHaveBeenCalledOnce());
  await waitFor(() => expect(screen.queryByRole("alertdialog")).toBeNull());
  await fireEvent.click(trigger);
  await fireEvent.click(screen.getByRole("button", { name: "Cancel" }));
  await waitFor(() => expect(document.activeElement).toBe(trigger));
});

describe("appearance settings", () => {
  it("renders visual theme cards, updates selection immediately, and keeps active focus on ArrowRight", async () => {
    vi.mocked(previewTheme).mockClear();
    updateSettings.mockClear();
    render(SettingsView, { props: { initialTab: "appearance", onclose() {}, oncleared() {}, onquickstart() {} } });

    const group = await screen.findByRole("radiogroup", { name: "Theme" });
    expect(group).toBeTruthy();
    const systemRadio = within(group).getByRole("radio", { name: "Follow system" });
    const lightRadio = within(group).getByRole("radio", { name: "Light" });
    const darkRadio = within(group).getByRole("radio", { name: "Dark" });

    expect(systemRadio.getAttribute("aria-checked")).toBe("true");
    expect(lightRadio.getAttribute("aria-checked")).toBe("false");
    expect(darkRadio.getAttribute("aria-checked")).toBe("false");

    await fireEvent.click(darkRadio);
    expect(previewTheme).toHaveBeenCalledWith("dark");
    await waitFor(() => expect(updateSettings).toHaveBeenCalledWith(expect.objectContaining({ theme: "dark" })));
    expect(darkRadio.getAttribute("aria-checked")).toBe("true");

    const appearanceTab = screen.getByRole("tab", { name: "Appearance" });
    appearanceTab.focus();
    await fireEvent.keyDown(appearanceTab, { key: "ArrowRight" });
    await waitFor(() => expect(document.activeElement).toBe(darkRadio));
    expect(darkRadio.getAttribute("aria-checked")).toBe("true");
  });

  it("renders localized theme card labels for Simplified Chinese", async () => {
    getSettings.mockResolvedValueOnce({ ...settings(), language: "zh-CN" });
    render(SettingsView, { props: { initialTab: "appearance", onclose() {}, oncleared() {}, onquickstart() {} } });

    const group = await screen.findByRole("radiogroup", { name: "主题" });
    expect(within(group).getByRole("radio", { name: "跟随系统" })).toBeTruthy();
    expect(within(group).getByRole("radio", { name: "浅色" })).toBeTruthy();
    expect(within(group).getByRole("radio", { name: "深色" })).toBeTruthy();
  });

  it("keeps language as a dropdown selector while omitting the empty footer toolbar", async () => {
    const { container } = render(SettingsView, { props: { initialTab: "appearance", onclose() {}, oncleared() {}, onquickstart() {} } });

    const languageTrigger = await screen.findByRole("button", { name: "Language" });
    expect(languageTrigger.getAttribute("aria-haspopup")).toBe("listbox");
    expect(container.querySelector(".settings-toolbar")).toBeNull();
  });

  it("switches macOS tray click behavior with a segmented control", async () => {
    platform.value = "macos";
    updateSettings.mockClear();
    render(SettingsView, { props: { initialTab: "general", onclose() {}, oncleared() {}, onquickstart() {} } });

    const group = await screen.findByRole("radiogroup", { name: "Clicking the tray icon" });
    expect(group).toBeTruthy();
    const quickRadio = within(group).getByRole("radio", { name: "Quick panel" });
    const mainRadio = within(group).getByRole("radio", { name: "Main window" });
    expect(quickRadio.getAttribute("aria-checked")).toBe("true");
    expect(mainRadio.getAttribute("aria-checked")).toBe("false");

    await fireEvent.click(mainRadio);
    await waitFor(() => expect(updateSettings).toHaveBeenCalledWith(expect.objectContaining({ tray_click_action: "history" })));
    expect(mainRadio.getAttribute("aria-checked")).toBe("true");
  });
});
