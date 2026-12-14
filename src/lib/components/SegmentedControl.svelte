<script lang="ts">
  import { RadioGroup } from "bits-ui";
  import type { LucideIcon } from "@lucide/svelte";

  export type SegmentedOption = {
    value: string;
    label: string;
    icon?: LucideIcon;
    disabled?: boolean;
  };

  let {
    value,
    items,
    ariaLabel,
    ariaLabelledby,
    minItemWidth,
    onchange,
  }: {
    value: string;
    items: SegmentedOption[];
    ariaLabel?: string;
    ariaLabelledby?: string;
    minItemWidth?: string;
    onchange: (value: string) => void;
  } = $props();
</script>

<div class="segmented-root" style:--segment-min-width={minItemWidth}>
  <RadioGroup.Root
    class="segmented-track"
    {value}
    onValueChange={(next) => { if (next) onchange(next); }}
    orientation="horizontal"
    loop={false}
    aria-label={ariaLabel}
    aria-labelledby={ariaLabelledby}
  >
    {#each items as item (item.value)}
      <RadioGroup.Item class="segmented-item" value={item.value} disabled={item.disabled}>
        {#if item.icon}
          {@const Icon = item.icon}
          <Icon size={14} strokeWidth={1.85} aria-hidden="true" />
        {/if}
        <span class="segmented-label" data-label={item.label}>{item.label}</span>
      </RadioGroup.Item>
    {/each}
  </RadioGroup.Root>
</div>

<style>
  .segmented-root{flex:none;display:inline-flex}
  .segmented-root :global(.segmented-track){
    display:inline-grid;
    grid-auto-flow:column;
    grid-auto-columns:minmax(var(--segment-min-width,0),1fr);
    align-items:center;
    gap:2px;
    height:32px;
    padding:2px;
    border:1px solid var(--hairline);
    border-radius:var(--radius-md);
    background:var(--bg-raised);
  }
  .segmented-root :global(.segmented-item){
    height:26px;
    padding:0 10px;
    display:inline-flex;
    align-items:center;
    justify-content:center;
    gap:5px;
    border:0;
    border-radius:var(--radius-sm);
    color:var(--text-2);
    background:transparent;
    font-size:var(--fs-ui);
    font-weight:500;
    line-height:1;
    white-space:nowrap;
    cursor:pointer;
    user-select:none;
    -webkit-user-select:none;
    transition:color var(--dur-fast) var(--ease-out),background var(--dur-fast) var(--ease-out);
  }
  .segmented-root :global(.segmented-label){
    display:inline-grid;
    justify-items:center;
    align-items:center;
  }
  .segmented-root :global(.segmented-label::after){
    content:attr(data-label);
    height:0;
    overflow:hidden;
    visibility:hidden;
    pointer-events:none;
    user-select:none;
    font-weight:600;
  }
  .segmented-root :global(.segmented-item:hover:not(:disabled)){color:var(--text-1);background:var(--bg-hover)}
  .segmented-root :global(.segmented-item[data-state="checked"]){
    color:var(--text-1);
    background:var(--bg-selected);
    box-shadow:inset 0 0 0 1px color-mix(in srgb,var(--text-3) 26%,var(--hairline));
    font-weight:600;
  }
  .segmented-root :global(.segmented-item:focus-visible){outline:2px solid var(--text-1);outline-offset:2px}
  .segmented-root :global(.segmented-item:disabled){opacity:.45;cursor:not-allowed}
  .segmented-root :global(.segmented-item svg){flex:none;color:var(--text-3);transition:color var(--dur-fast) var(--ease-out)}
  .segmented-root :global(.segmented-item:hover:not(:disabled) svg),
  .segmented-root :global(.segmented-item[data-state="checked"] svg){color:var(--text-1)}

  @media(prefers-reduced-motion:reduce){
    .segmented-root :global(.segmented-item),
    .segmented-root :global(.segmented-item svg){transition:none}
  }
  @media(forced-colors:active){
    .segmented-root :global(.segmented-item[data-state="checked"]){background:Highlight;color:HighlightText}
  }
</style>
