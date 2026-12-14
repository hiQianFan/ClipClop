<script lang="ts">
  import { RadioGroup } from "bits-ui";
  import AppSelect from "$lib/components/AppSelect.svelte";
  import { t } from "$lib/i18n/index.svelte";
  import type { LanguagePreference, Theme } from "./api";

  let {
    theme,
    language,
    onthemechange,
    onlanguagechange,
    heading = $bindable(),
  }: {
    theme: Theme;
    language: LanguagePreference;
    onthemechange: (value: Theme) => void;
    onlanguagechange: (value: LanguagePreference) => void;
    heading?: HTMLHeadingElement;
  } = $props();

  const themeItems = $derived<Array<{ value: Theme; label: string }>>([
    { value: "system", label: t("settings.followSystem") },
    { value: "light", label: t("settings.light") },
    { value: "dark", label: t("settings.dark") },
  ]);

  const languageItems = $derived([
    { value: "system", label: t("settings.languageSystem") },
    { value: "zh-CN", label: t("settings.languageChinese") },
    { value: "en", label: t("settings.languageEnglish") },
  ]);
</script>

{#snippet miniPanel(variant: "light" | "dark", split = false)}
  <span class={`mini-panel variant-${variant}${split ? " panel-split" : ""}`}>
    <span class="mini-list">
      <span class="mini-item active"></span>
      <span class="mini-item"></span>
      <span class="mini-item"></span>
    </span>
    <span class="mini-main">
      <span class="mini-canvas"></span>
      <span class="mini-footer">
        <span class="mini-meta"></span>
        <span class="mini-action"></span>
      </span>
    </span>
  </span>
{/snippet}

<h1 bind:this={heading} id="settings-section-title" tabindex="-1">{t("settings.appearance")}</h1>

<section class="appearance-theme" aria-labelledby="appearance-theme-label">
  <strong id="appearance-theme-label">{t("settings.theme")}</strong>
  <RadioGroup.Root
    class="theme-grid"
    value={theme}
    onValueChange={(value) => { if (value) onthemechange(value as Theme); }}
    orientation="horizontal"
    loop={false}
    aria-labelledby="appearance-theme-label"
  >
    {#each themeItems as item (item.value)}
      <RadioGroup.Item class="theme-card" value={item.value}>
        <span class="theme-frame" aria-hidden="true">
          <span class="theme-thumb">
            {#if item.value === "system"}
              <span class="scene scene-auto">
                <span class="mini-panel-shell">
                  {@render miniPanel("dark")}
                  {@render miniPanel("light", true)}
                </span>
              </span>
            {:else}
              <span class={`scene scene-${item.value}`}>
                <span class="mini-panel-shell">
                  {@render miniPanel(item.value)}
                </span>
              </span>
            {/if}
          </span>
        </span>
        <span class="theme-label">{item.label}</span>
      </RadioGroup.Item>
    {/each}
  </RadioGroup.Root>
</section>

<div class="row">
  <span>
    <strong id="appearance-language-label">{t("settings.language")}</strong>
  </span>
  <AppSelect
    value={language}
    items={languageItems}
    ariaLabel={t("settings.language")}
    onchange={(value) => onlanguagechange(value as LanguagePreference)}
  />
</div>

<style>
  h1{margin:18px 0 4px;font-size:var(--fs-heading);font-weight:680;line-height:1.3;letter-spacing:-.01em}
  h1:focus{outline:none}
  strong{font-size:var(--fs-body)}

  .appearance-theme{padding:16px 0 20px;border-bottom:1px solid var(--hairline)}
  .appearance-theme :global(.theme-grid){display:grid;grid-template-columns:repeat(3,minmax(0,152px));gap:14px;margin-top:12px}
  .appearance-theme :global(.theme-card){display:flex;flex-direction:column;align-items:center;gap:8px;padding:0;border:0;border-radius:var(--radius-lg);background:transparent;color:var(--text-2);cursor:pointer;text-align:center}
  .appearance-theme :global(.theme-card:focus-visible){outline:none}

  .theme-frame{display:block;width:100%;padding:3px;border:1px solid var(--hairline);border-radius:var(--radius-lg);background:var(--bg-raised);transition:border-color var(--dur-fast) var(--ease-out),background var(--dur-fast) var(--ease-out)}
  .theme-thumb{position:relative;display:block;width:100%;height:94px;border:1px solid var(--hairline);border-radius:var(--radius-md);overflow:hidden}
  .theme-label{color:var(--text-2);font-size:var(--fs-ui);font-weight:500;line-height:1.3;transition:color var(--dur-fast) var(--ease-out)}

  .appearance-theme :global(.theme-card:hover .theme-frame){border-color:var(--text-3);background:var(--bg-hover)}
  .appearance-theme :global(.theme-card:hover .theme-label){color:var(--text-1)}
  .appearance-theme :global(.theme-card[data-state="checked"] .theme-frame){border-color:var(--text-1);box-shadow:inset 0 0 0 1px var(--text-1);background:var(--bg-selected)}
  .appearance-theme :global(.theme-card[data-state="checked"] .theme-label){color:var(--text-1);font-weight:600}
  .appearance-theme :global(.theme-card:focus-visible .theme-frame){outline:2px solid var(--text-1);outline-offset:2px}

  .scene{position:absolute;inset:0;display:block}
  .scene-light{
    --m-shell-border:#d4d9df;
    --m-shadow:0 2px 6px rgba(24,28,32,.12);
    background:#dfe3e7;
  }
  .scene-dark{
    --m-shell-border:#2d3136;
    --m-shadow:0 2px 8px rgba(0,0,0,.42);
    background:#0f1012;
  }
  .scene-auto{
    --m-shell-border:color-mix(in srgb,var(--text-2) 28%,var(--hairline));
    --m-shadow:0 2px 7px rgba(15,18,22,.22);
    background:color-mix(in srgb,var(--bg-selected) 68%,var(--bg-shell));
  }

  .mini-panel-shell{
    position:absolute;
    inset:10px 11px;
    border-radius:var(--radius-md);
    box-shadow:var(--m-shadow);
    overflow:hidden;
  }
  .mini-panel-shell::after{
    content:"";
    position:absolute;
    inset:0;
    border-radius:inherit;
    border:1px solid var(--m-shell-border);
    pointer-events:none;
  }

  .mini-panel{
    position:absolute;
    inset:0;
    padding:7px;
    display:grid;
    grid-template-columns:36% 1fr;
    gap:6px;
    background:var(--m-shell);
  }
  .variant-light{
    --m-shell:#f2f3f4;
    --m-raised:#ffffff;
    --m-block:#e6e9ed;
    --m-selected:#cfd5dc;
    --m-hairline:#d4d9df;
    --m-ink-1:#1c1e20;
  }
  .variant-dark{
    --m-shell:#17181a;
    --m-raised:#202326;
    --m-block:#23262a;
    --m-selected:#34383e;
    --m-hairline:#2d3136;
    --m-ink-1:#eceef0;
  }
  .panel-split{
    -webkit-mask-image:linear-gradient(104deg,#000 calc(54% - 0.6px),transparent calc(54% + 0.6px));
    mask-image:linear-gradient(104deg,#000 calc(54% - 0.6px),transparent calc(54% + 0.6px));
  }

  .mini-list{display:flex;flex-direction:column;gap:5px}
  .mini-item{flex:1;border-radius:var(--radius-sm);background:var(--m-block)}
  .mini-item.active{background:var(--m-selected)}

  .mini-main{display:flex;flex-direction:column;gap:6px}
  .mini-canvas{flex:1;border:1px solid var(--m-hairline);border-radius:var(--radius-sm);background:var(--m-raised)}
  .mini-footer{height:10px;flex:none;display:flex;align-items:center;justify-content:space-between;gap:6px}
  .mini-meta{width:44%;height:6px;border-radius:var(--radius-pill);background:var(--m-block)}
  .mini-action{width:28%;height:8px;border-radius:var(--radius-sm);background:var(--m-ink-1)}

  .row{min-height:68px;padding-block:12px;display:flex;align-items:center;justify-content:space-between;gap:24px;border-bottom:1px solid var(--hairline)}
  .row>span{flex:1 1 auto;min-width:0;display:flex;flex-direction:column;gap:3px}

  @media(prefers-reduced-motion:reduce){.theme-frame,.theme-label{transition:none}}
  @media(forced-colors:active){
    .appearance-theme :global(.theme-card[data-state="checked"] .theme-frame){border-color:Highlight;box-shadow:inset 0 0 0 1px Highlight}
  }
</style>
