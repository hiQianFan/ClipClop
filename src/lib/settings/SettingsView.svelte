<script lang="ts">
  import { onDestroy, onMount, tick, untrack } from "svelte";
  import { AlertDialog, Tabs } from "bits-ui";
  import {
    ArrowLeft,
    CircleArrowDown,
    History,
    Info,
    Keyboard,
    Palette,
    ShieldCheck,
    SlidersHorizontal,
    type LucideIcon,
  } from "@lucide/svelte";
  import Icon from "@iconify/svelte/dist/OfflineIcon.svelte";
  import githubIcon from "@iconify-icons/simple-icons/github";
  import { clearHistory } from "$lib/history/api";
  import { applyTheme, getSettings, openLogDir, openRepository, openWebsite, previewTheme, updateSettings, type LanguagePreference, type Settings, type Theme } from "./api";
  import AppSelect from "$lib/components/AppSelect.svelte";
  import ConfirmDialog from "$lib/components/ConfirmDialog.svelte";
  import ActionToolbar from "$lib/components/ActionToolbar.svelte";
  import { currentPlatform, type ShortcutPlatform } from "./shortcuts";
  import { DEVELOPMENT_VERSION } from "$lib/updater/api";
  import { updateStore } from "$lib/updater/store.svelte";
  import { effectiveLocale, formatNumber, localizedError, setLanguagePreference, t } from "$lib/i18n/index.svelte";
  import GeneralSettings from "./GeneralSettings.svelte";
  import AppearanceSettings from "./AppearanceSettings.svelte";
  import ShortcutSettings from "./ShortcutSettings.svelte";
  import UpdateSettings from "./UpdateSettings.svelte";
  import PermissionSettings from "./PermissionSettings.svelte";

  type Tab = "general" | "history" | "appearance" | "shortcuts" | "permissions" | "updates" | "about";
  const platform: ShortcutPlatform = currentPlatform();
  const tabs: Tab[] = platform === "macos" ? ["general", "history", "appearance", "shortcuts", "permissions", "updates", "about"] : ["general", "history", "appearance", "shortcuts", "updates", "about"];
  const tabIcons: Record<Tab, LucideIcon> = {
    general: SlidersHorizontal,
    history: History,
    appearance: Palette,
    shortcuts: Keyboard,
    permissions: ShieldCheck,
    updates: CircleArrowDown,
    about: Info,
  };

  let { initialTab = "general", focusPermission = false, onclose, oncleared, onquickstart, onenterdemo }: { initialTab?: Tab; focusPermission?: boolean; onclose: () => void; oncleared: () => void; onquickstart: () => void; onenterdemo?: () => Promise<void> } = $props();
  let settings = $state<Settings | null>(null);
  let tab = $state<Tab>("general");
  let status = $state("");
  let savePromise: Promise<boolean> | null = null;
  const appVersion = $derived(updateStore.appVersion);
  let confirmClear = $state(false);
  let clearing = $state(false);
  let clearError = $state("");
  let confirmDemo = $state(false);
  let enteringDemo = $state(false);
  let demoError = $state("");
  let cancelDemoButton = $state<HTMLButtonElement | null>(null);
  let navFocusRing = $state(false);
  let savedSettings = $state<Settings | null>(null);
  let destroyed = false;
  const beforePermissionRestart = () => save();
  let navButtons = $state<Array<HTMLButtonElement | null>>(Array(tabs.length).fill(null));
  let sectionHeading = $state<HTMLHeadingElement>();
  let clearTrigger = $state<HTMLButtonElement>();
  const normalizeTab = (value: Tab): Tab => value === "permissions" && platform !== "macos" ? "general" : value;
  const retentionItems = $derived([
    ...[1, 7, 30, 90].map((count) => ({ value: String(count), label: t("settings.days", { count: formatNumber(count) }) })),
    { value: "365", label: t("settings.year") },
    { value: "none", label: t("settings.forever") },
  ]);
  const historyLimitItems = $derived([
    ...[100, 500, 1000, 5000].map((count) => ({ value: String(count), label: t("settings.items", { count: formatNumber(count) }) })),
    { value: "none", label: t("settings.unlimited") },
  ]);


  onMount(() => {
    tab = normalizeTab(initialTab);
    void load();
  });
  onDestroy(() => {
    destroyed = true;
  });

  $effect(() => {
    effectiveLocale();
    untrack(() => {
      status = "";
    });
  });

  $effect(() => {
    const current = settings ? JSON.stringify(settings) : null;
    const saved = savedSettings ? JSON.stringify(savedSettings) : null;
    if (current && saved && current !== saved) untrack(() => void save());
  });

  $effect(() => {
    const requestedTab = normalizeTab(initialTab);
    const focusRequested = focusPermission;
    untrack(() => {
      tab = requestedTab;
      if (settings && !focusRequested) requestAnimationFrame(() => navButtons[tabs.indexOf(tab)]?.focus());
    });
  });

  async function load() {
    void updateStore.hydrate();
    try {
      const loaded = await getSettings();
      if (destroyed) return;
      settings = loaded;
      savedSettings = { ...loaded };
      applyTheme(loaded.theme);
      setLanguagePreference(loaded.language);
      await tick();
      if (!focusPermission) requestAnimationFrame(() => navButtons[tabs.indexOf(tab)]?.focus());
    }
    catch (reason) { if (!destroyed) status = t("settings.loadFailed", { error: localizedError(reason) }); }
  }

  function selectTab(next: Tab) {
    tab = next;
  }

  async function focusDetail() {
    await tick();
    const settingsContent = document.querySelector<HTMLElement>('.settings-content[data-state="active"]');
    const first = settingsContent?.querySelector<HTMLElement>(
      'input:not([disabled]), select:not([disabled]), button:not([disabled]):not([tabindex="-1"]), [tabindex="0"]',
    );
    const target = first ?? sectionHeading;
    target?.focus();
    target?.scrollIntoView?.({ block: "nearest", inline: "nearest" });
  }

  async function onNavKeydown(event: KeyboardEvent) {
    if (event.key === "ArrowRight" || (event.key === "Tab" && !event.shiftKey)) {
      event.preventDefault();
      await focusDetail();
    }
  }

  function onContentKeydown(event: KeyboardEvent) {
    if (
      event.key !== "ArrowLeft"
      || event.defaultPrevented
      || event.target instanceof HTMLInputElement
      || event.target instanceof HTMLSelectElement
      || event.target instanceof HTMLTextAreaElement
      || (event.target instanceof Element && event.target.closest("[role='listbox']"))
    ) return;
    event.preventDefault();
    event.stopPropagation();
    const target = navButtons[tabs.indexOf(tab)];
    target?.focus();
    target?.scrollIntoView?.({ block: "nearest" });
  }

  async function save(): Promise<boolean> {
    if (!settings) return false;
    if (savePromise) {
      const succeeded = await savePromise;
      if (!succeeded) return false;
      return JSON.stringify(settings) === JSON.stringify(savedSettings) ? true : save();
    }
    if (JSON.stringify(settings) === JSON.stringify(savedSettings)) return true;
    const snapshot = { ...settings };
    status = "";
    savePromise = (async () => {
      try {
        const saved = await updateSettings(snapshot);
        if (!destroyed) {
          if (JSON.stringify(settings) === JSON.stringify(snapshot)) settings = { ...saved };
          savedSettings = { ...saved };
          setLanguagePreference(saved.language);
          applyTheme(saved.theme);
        }
        return true;
      } catch (reason) {
        if (!destroyed && savedSettings && JSON.stringify(settings) === JSON.stringify(snapshot)) {
          settings = { ...savedSettings };
          previewTheme(savedSettings.theme);
          setLanguagePreference(savedSettings.language);
        }
        if (!destroyed) status = t("settings.saveFailed", { error: localizedError(reason) });
        return false;
      } finally {
        savePromise = null;
      }
    })();
    const succeeded = await savePromise;
    if (succeeded && settings && JSON.stringify(settings) !== JSON.stringify(savedSettings)) return save();
    return succeeded;
  }

  function requestClear() {
    clearError = "";
    confirmClear = true;
  }

  function cancelClear() {
    if (clearing) return;
    confirmClear = false;
  }

  // The store owns the async lifecycle; these just trigger it. State updates flow
  // back through the derived reads above, so closing/reopening the view mid-task
  // never loses progress.
  async function checkUpdates() {
    await updateStore.check();
    if (!destroyed && settings) {
      try { settings.last_update_check = (await getSettings()).last_update_check; }
      catch { /* The update result remains useful when refreshing this timestamp fails. */ }
    }
  }

  async function removeAll() {
    if (clearing) return;
    clearing = true;
    clearError = "";
    try {
      await clearHistory(); confirmClear = false; status = t("settings.cleared"); oncleared();
    } catch (reason) { clearError = t("settings.clearFailed", { error: localizedError(reason) }); }
    finally { clearing = false; }
  }

  async function enterDemo() {
    if (!onenterdemo || enteringDemo) return;
    enteringDemo = true;
    demoError = "";
    try {
      if (!await save()) return;
      await onenterdemo();
      confirmDemo = false;
    }
    catch (reason) { demoError = t("settings.demoEnterFailed", { error: localizedError(reason) }); }
    finally { enteringDemo = false; }
  }

  async function openLogs() {
    try { await openLogDir(); }
    catch (reason) { status = t("settings.openLogsFailed", { error: localizedError(reason) }); }
  }

  async function openGithub() {
    try { await openRepository(); }
    catch (reason) { status = t("settings.openGithubFailed", { error: localizedError(reason) }); }
  }

  async function openHomepage() {
    try { await openWebsite(); }
    catch (reason) { status = t("settings.openWebsiteFailed", { error: localizedError(reason) }); }
  }

  function previewLanguage() {
    if (!settings) return;
    setLanguagePreference(settings.language);
  }
  function changeTheme(value: string) {
    if (!settings) return;
    settings.theme = value as Theme;
    previewTheme(settings.theme);
  }
  function changeLanguage(value: string) {
    if (!settings) return;
    settings.language = value as LanguagePreference;
    previewLanguage();
  }
  function displayVersion(version: string) {
    if (version === DEVELOPMENT_VERSION) return t("update.devVersion");
    return version === "__clipclop_unknown__" ? t("common.unknown") : version;
  }

  function onKeydown(event: KeyboardEvent) {
    if (event.key === "Tab") navFocusRing = true;
    else if (["ArrowUp", "ArrowDown", "Home", "End"].includes(event.key)) navFocusRing = false;
    if (event.defaultPrevented) return;
    if (event.key === "Escape") {
      event.preventDefault();
      if (confirmClear) cancelClear();
      else onclose();
    }
  }
</script>

<svelte:window onkeydown={onKeydown} onpointerdown={() => navFocusRing = false} />

<div class="settings-shell">
  <header class="settings-header">
    <button class="back-button pressable" aria-label={t("common.back")} onclick={onclose}><ArrowLeft size={15} aria-hidden="true" /><strong>{t("settings.title")}</strong></button>
    <span class="header-drag" data-tauri-drag-region></span>
    <span class="header-status" aria-live="polite" aria-atomic="true">{status}</span>
  </header>
  <Tabs.Root class="settings-body" value={tab} onValueChange={(value) => selectTab(value as Tab)} orientation="vertical" activationMode="automatic" loop={true}>
    <Tabs.List class={`settings-nav${navFocusRing ? " tab-focus" : ""}`} aria-label={t("settings.categories")}>
      {#each tabs as navTab, index}
        {@const NavIcon = tabIcons[navTab]}
        {#if navTab === "updates"}<span class="nav-separator" aria-hidden="true"></span>{/if}
        <Tabs.Trigger bind:ref={navButtons[index]} value={navTab} class={tab === navTab ? "active" : ""} onkeydown={onNavKeydown}><NavIcon size={15} strokeWidth={1.85} aria-hidden="true" /><span>{t(navTab === "permissions" ? "settings.permissionsNav" : `settings.${navTab}` as "settings.general")}</span></Tabs.Trigger>
      {/each}
    </Tabs.List>
    {#each tabs as panelTab}
    <Tabs.Content value={panelTab} class={`settings-content${panelTab === "updates" ? " updates-content" : ""}`} tabindex={-1} onkeydown={onContentKeydown}>
      {#if settings}
        {#if panelTab === "general"}
          <GeneralSettings bind:settings {platform} {onquickstart} ondemo={() => confirmDemo = true} onerror={(message) => status = message} bind:heading={sectionHeading} />
        {:else if panelTab === "history"}
          <h1 bind:this={sectionHeading} id="settings-section-title" tabindex="-1">{t("settings.history")}</h1>
          <section class="settings-group" aria-labelledby="history-group-retention">
            <h2 id="history-group-retention">{t("settings.historyGroupRetention")}</h2>
            <div class="row"><span><strong>{t("settings.retention")}</strong><small>{t("settings.retentionHelp")}</small></span><AppSelect value={settings.retention_days === null ? "none" : String(settings.retention_days)} items={retentionItems} ariaLabel={t("settings.retention")} onchange={(value) => settings!.retention_days = value === "none" ? null : Number(value) as Settings["retention_days"]} /></div>
            <div class="row"><span><strong>{t("settings.historyLimit")}</strong><small>{t("settings.historyLimitHelp")}</small></span><AppSelect value={settings.history_limit === null ? "none" : String(settings.history_limit)} items={historyLimitItems} ariaLabel={t("settings.historyLimit")} onchange={(value) => settings!.history_limit = value === "none" ? null : Number(value) as Settings["history_limit"]} /></div>
            {#if settings.retention_days === null || settings.history_limit === null}<p class="retention-warning">{t("settings.retentionWarning")}</p>{/if}
          </section>
          <section class="settings-group" aria-labelledby="history-group-behavior">
            <h2 id="history-group-behavior">{t("settings.historyGroupBehavior")}</h2>
            <div class="row setting-row"><span><strong id="move-used-label">{t("settings.moveUsedToTop")}</strong><small id="move-used-help">{t("settings.moveUsedToTopHelp")}</small></span><label class="switch"><input type="checkbox" role="switch" aria-labelledby="move-used-label" aria-describedby="move-used-help" bind:checked={settings.move_used_to_top} /><span class="switch-track"></span></label></div>
            <div class="row setting-row"><span><strong id="restore-pos-label">{t("settings.restoreBrowsePosition")}</strong><small id="restore-pos-help">{t("settings.restoreBrowsePositionHelp")}</small></span><label class="switch"><input type="checkbox" role="switch" aria-labelledby="restore-pos-label" aria-describedby="restore-pos-help" bind:checked={settings.restore_browse_position} /><span class="switch-track"></span></label></div>
            <div class="row setting-row"><span><strong id="preserve-search-label">{t("settings.preserveSearchConditions")}</strong><small id="preserve-search-help">{t("settings.preserveSearchConditionsHelp")}</small></span><label class="switch"><input type="checkbox" role="switch" aria-labelledby="preserve-search-label" aria-describedby="preserve-search-help" bind:checked={settings.preserve_search_conditions} /><span class="switch-track"></span></label></div>
            <div class="row setting-row"><span><strong id="trim-whitespace-label">{t("settings.trimWhitespace")}</strong><small id="trim-whitespace-help">{t("settings.trimWhitespaceHelp")}</small></span><label class="switch"><input type="checkbox" role="switch" aria-labelledby="trim-whitespace-label" aria-describedby="trim-whitespace-help" bind:checked={settings.trim_whitespace} /><span class="switch-track"></span></label></div>
          </section>
          <div class="settings-data-group">
            <div class="row"><span><strong>{t("settings.data")}</strong><small>{t("settings.dataHelp")}</small></span><button bind:this={clearTrigger} class="danger" onclick={requestClear}>{t("settings.clearAll")}</button></div>
          </div>
        {:else if panelTab === "appearance"}
          <AppearanceSettings
            theme={settings.theme}
            language={settings.language}
            onthemechange={changeTheme}
            onlanguagechange={changeLanguage}
            bind:heading={sectionHeading}
          />
        {:else if panelTab === "shortcuts"}
          <ShortcutSettings {settings} {platform} onerror={(message) => status = message} bind:heading={sectionHeading} />
        {:else if panelTab === "permissions"}
          <PermissionSettings active={tab === "permissions"} focusRequested={focusPermission} onerror={(message) => status = message} bind:heading={sectionHeading} beforeRestart={beforePermissionRestart} />
        {:else if panelTab === "updates"}
          <UpdateSettings bind:settings onchecked={checkUpdates} onerror={(message) => status = message} bind:heading={sectionHeading} />
        {:else}
          <h1 bind:this={sectionHeading} id="settings-section-title" tabindex="-1" class="visually-hidden">{t("settings.about")}</h1>
          <div class="about"><img src="/app-icon-rounded.png" alt={t("settings.iconAlt")} /><h2>ClipClop</h2><p>{t("settings.tagline")}</p><small>{t("settings.version", { version: displayVersion(appVersion) })}</small><div class="about-links"><button class="website" onclick={() => void openHomepage()}><span class="brand-mark" aria-hidden="true"></span>clipclop.io</button><button class="github" aria-label={t("settings.github")} title={t("settings.github")} onclick={() => void openGithub()}><Icon icon={githubIcon} width={18} aria-hidden="true" /></button></div>
            <button class="log-door" title={t("settings.diagnosticsHelp")} onclick={() => void openLogs()}>{t("settings.diagnostics")}</button>
          </div>
        {/if}
      {:else}<div class="loading" role="status">{status || t("settings.loading")}</div>{/if}
    </Tabs.Content>
    {/each}
  </Tabs.Root>
  <ConfirmDialog open={confirmClear} title={t("settings.clearConfirm")} description={t("settings.clearConfirmHelp")}
    action={t("settings.clear")} busy={clearing} error={clearError}
    onopenchange={(open) => { if (open) requestClear(); else cancelClear(); }}
    onconfirm={() => void removeAll()} onrestorefocus={() => clearTrigger?.focus()} />
  <AlertDialog.Root open={confirmDemo} onOpenChange={(open) => { confirmDemo = open; if (!open) demoError = ""; }}>
    <AlertDialog.Portal>
      <AlertDialog.Overlay class="dialog-overlay" />
      <AlertDialog.Content class="demo-dialog" onOpenAutoFocus={(event) => { event.preventDefault(); cancelDemoButton?.focus(); }}>
        <div class="dialog-copy"><AlertDialog.Title class="dialog-title">{t("settings.demoConfirmTitle")}</AlertDialog.Title><AlertDialog.Description class="dialog-description">{t("settings.demoConfirmHelp")}</AlertDialog.Description>{#if demoError}<p class="dialog-error" role="alert">{demoError}</p>{/if}</div>
        <ActionToolbar class="dialog-actions"><AlertDialog.Cancel bind:ref={cancelDemoButton} class="toolbar-button pressable" disabled={enteringDemo}>{t("common.cancel")}</AlertDialog.Cancel><button class="toolbar-button primary pressable" disabled={enteringDemo} aria-busy={enteringDemo} onclick={() => void enterDemo()}>{enteringDemo ? t("settings.demoEntering") : t("settings.enterDemoAction")}</button></ActionToolbar>
      </AlertDialog.Content>
    </AlertDialog.Portal>
  </AlertDialog.Root>
</div>

<style>
  .settings-shell{grid-column:1/-1;grid-row:1/4;min-height:0;display:grid;grid-template-rows:48px minmax(0,1fr)}.settings-header{display:flex;align-items:center;padding:0 14px;border-bottom:1px solid var(--hairline)}.back-button{height:30px;padding:0 8px!important;display:flex;align-items:center;gap:5px;border:1px solid transparent;color:var(--text-2);font-size:var(--fs-ui)}.back-button:hover{border-color:color-mix(in srgb,var(--hairline) 60%,transparent);color:var(--text-2);background:color-mix(in srgb,var(--bg-hover) 65%,transparent)}.back-button:active{border-color:var(--hairline);background:var(--bg-selected)}.back-button strong{font-size:inherit;font-weight:600}.header-status{min-width:0;margin-left:auto;overflow:hidden;color:var(--text-3);font-size:var(--fs-ui);text-overflow:ellipsis;white-space:nowrap}button{padding:8px 10px;border-radius:var(--radius-md);color:var(--text-2);background:transparent;font-size:var(--fs-ui);line-height:1.4}button:hover{color:var(--text-1);background:var(--bg-hover)}button:focus-visible{outline:2px solid var(--text-1);outline-offset:2px}.row{min-height:68px;padding-block:12px;display:flex;align-items:center;justify-content:space-between;gap:24px;border-bottom:1px solid var(--hairline)}.row>span{flex:1 1 auto;min-width:0;display:flex;flex-direction:column;gap:3px}strong{font-size:var(--fs-body)}small{color:var(--text-3);font-size:var(--fs-ui);line-height:1.4}.settings-group{margin-top:16px}.settings-group h2{margin:0;padding-bottom:6px;border-bottom:1px solid var(--hairline);color:var(--text-2);font-size:var(--fs-ui);font-weight:600}.settings-data-group{margin-top:20px;border-top:1px solid var(--hairline)}.about,.loading{height:100%;display:grid;place-content:center;justify-items:center;gap:8px;text-align:center}.about{position:relative}.about img{width:88px;height:88px}.about h2,.about p{margin:0}.about p{color:var(--text-2);font-size:var(--fs-ui)}.about-links{display:flex;align-items:center;gap:4px}.website{display:flex;align-items:center;gap:6px}.brand-mark{width:16px;height:16px;background:currentColor;mask:url('/clipclop-mark.svg') center/contain no-repeat;-webkit-mask:url('/clipclop-mark.svg') center/contain no-repeat}.github{width:32px;height:32px;padding:0;display:grid;place-items:center}.log-door{position:absolute;bottom:8px;left:50%;transform:translateX(-50%);min-height:0;padding:4px 8px;color:var(--text-3);font-size:var(--fs-meta);font-weight:400;opacity:.7}.log-door:hover{color:var(--text-2);background:transparent;opacity:1}.danger{border-color:color-mix(in srgb,var(--danger) 35%,var(--hairline));color:var(--danger)}.danger:hover:not(:disabled){border-color:var(--danger-fill);color:var(--danger-on);background:var(--danger-fill)}button:disabled{opacity:.45;cursor:not-allowed}button:disabled:hover{background:transparent}.visually-hidden{position:absolute;width:1px;height:1px;padding:0;margin:-1px;overflow:hidden;clip:rect(0,0,0,0);white-space:nowrap;border:0}
  .nav-separator{height:1px;margin:8px 6px;background:var(--hairline)}
  /* Setting-row contract: text zone flexes (rule above), action zone is protected
     and never compresses. Every row's action lives in one of these. */
  .row>button{flex:none;border:1px solid var(--hairline)}
  /* Unified action-button sizing across every section. */
  .row>button{min-height:32px;padding:0 12px;white-space:nowrap}
  .switch{position:relative;flex:none;width:44px;height:44px;cursor:pointer}.switch input{position:absolute;width:1px;height:1px;margin:-1px;padding:0;overflow:hidden;clip:rect(0,0,0,0);clip-path:inset(50%);white-space:nowrap}.switch-track{position:absolute;left:4px;top:12px;width:36px;height:20px;border:1px solid color-mix(in srgb,var(--text-2) 42%,var(--bg-selected));border-radius:var(--radius-pill);background:var(--bg-selected);transition:background var(--dur-fast) ease-out,border-color var(--dur-fast) ease-out}.switch-track:after{content:"";position:absolute;left:1px;top:1px;width:16px;height:16px;border-radius:50%;background:#fff;box-shadow:0 1px 3px rgba(0,0,0,.22);transition:transform var(--dur-fast) ease-out}.switch input:checked+.switch-track{border-color:var(--action);background:var(--action)}.switch input:checked+.switch-track:after{transform:translateX(16px);background:var(--action-on)}.switch input:focus-visible+.switch-track{outline:2px solid var(--text-2);outline-offset:3px}.switch:hover .switch-track{border-color:var(--text-2)}.switch:hover input:checked+.switch-track{border-color:var(--action)}.retention-warning{margin:10px 0;padding:9px 11px;border-radius:var(--radius-md);color:var(--text-2);background:var(--bg-raised);font-size:var(--fs-ui);line-height:1.5}@media(prefers-reduced-motion:reduce){.switch-track,.switch-track:after{transition:none}}@media(forced-colors:active){.switch-track{border:1px solid ButtonText;background:Canvas}.switch-track:after{background:ButtonText}.switch input:checked+.switch-track{background:Highlight}.switch input:checked+.switch-track:after{background:HighlightText}}
  .settings-shell :global(.settings-body){grid-row:2;min-height:0;display:grid;grid-template-columns:clamp(168px,22%,192px) minmax(0,1fr)}
  .settings-shell :global(.settings-nav){display:flex;flex-direction:column;gap:3px;padding:14px 12px;border-right:1px solid var(--hairline)}
  .settings-shell :global(.settings-nav button){min-height:40px;padding:0 12px;display:flex;align-items:center;gap:9px;border:0;border-radius:var(--radius-md);color:var(--text-2);background:transparent;text-align:left;font-size:var(--fs-body);font-weight:600;line-height:1.4}
  .settings-shell :global(.settings-nav button svg){flex:none;color:var(--text-3);transition:color var(--dur-fast) var(--ease-out)}
  .settings-shell :global(.settings-nav button:hover),.settings-shell :global(.settings-nav button.active){color:var(--text-1);background:var(--bg-hover)}
  .settings-shell :global(.settings-nav button:hover svg),.settings-shell :global(.settings-nav button.active svg){color:var(--text-1)}
  .settings-shell :global(.settings-nav button.active){background:var(--bg-selected)}
  .settings-shell :global(.settings-nav button:focus-visible){outline:none}
  .settings-shell :global(.settings-nav.tab-focus button:focus-visible){box-shadow:inset 0 0 0 2px var(--text-1)}
  .settings-shell :global(.settings-content){min-width:0;min-height:0;overflow:auto;padding:0 24px 20px}
  .settings-shell :global(.settings-content h1){margin:18px 0 4px;font-size:var(--fs-heading);font-weight:680;line-height:1.3;letter-spacing:-.01em}
  .settings-shell :global(.settings-content h1:focus){outline:none}
  .settings-shell :global(.settings-content>label){min-height:68px;padding-block:12px;display:flex;align-items:center;justify-content:space-between;gap:24px;border-bottom:1px solid var(--hairline)}
  .settings-shell :global(.settings-content>label>select){flex:none}
  .settings-shell :global(.settings-content.updates-content){overflow:hidden;padding-bottom:0}
  .header-drag{min-width:24px;flex:1;align-self:stretch}
  .settings-header{gap:10px}
  .header-status{max-width:50%;margin-left:0;color:var(--text-2)}
  :global(.dialog-overlay){position:fixed;inset:20px;z-index:var(--z-modal-backdrop);border-radius:var(--radius-xl);background:color-mix(in srgb,var(--text-1) 28%,transparent)}
  :global(.demo-dialog){position:fixed;z-index:var(--z-modal);top:50%;left:50%;width:min(380px,calc(100vw - 64px));overflow:hidden;transform:translate(-50%,-50%);border:1px solid var(--hairline);border-radius:var(--radius-lg);background:var(--bg-raised);box-shadow:var(--menu-shadow)}
  :global(.dialog-copy){padding:var(--space-10)}:global(.dialog-title){margin:0 0 var(--space-4);color:var(--text-1);font-size:var(--fs-heading);font-weight:680;line-height:var(--lh-tight);letter-spacing:-.01em;text-wrap:balance}:global(.dialog-description){max-width:46ch;margin:0;color:var(--text-2);font-size:var(--fs-ui);line-height:var(--lh-snug);text-wrap:pretty}:global(.dialog-error){margin:var(--space-6) 0 0;color:var(--danger);font-size:var(--fs-ui);line-height:var(--lh-snug)}:global(.demo-dialog .dialog-actions){min-height:49px;padding:var(--space-4) var(--space-7)}:global(.demo-dialog .dialog-actions .toolbar-button){min-width:72px}:global(.demo-dialog .dialog-actions .primary){min-width:96px}
  @media(prefers-reduced-motion:no-preference){:global(.dialog-overlay){transition:opacity var(--dur-mid) var(--ease-out)}:global(.demo-dialog){transition:opacity var(--dur-mid) var(--ease-out),transform var(--dur-mid) var(--ease-out)}:global(.dialog-overlay[data-starting-style]),:global(.dialog-overlay[data-ending-style]){opacity:0}:global(.demo-dialog[data-starting-style]),:global(.demo-dialog[data-ending-style]){opacity:0;transform:translate(-50%,-50%) scale(.97)}}
</style>
