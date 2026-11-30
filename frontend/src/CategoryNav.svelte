<script lang="ts">
  import { onMount } from 'svelte';
  import { ChevronDown, Headphones, House, LayoutGrid, Shirt, Sparkles, Volleyball } from '@lucide/svelte';
  import { api, params } from './api';
  import TaxonomyBrowser from './TaxonomyBrowser.svelte';

  let { category, storefrontHome }: { category: string | null; storefrontHome: boolean } = $props();

  const shortcutGroups = [
    { icon: Headphones, names: ['Electronics', 'Computers & Tablets', 'Cell Phones & Accessories'] },
    { icon: Shirt, names: ['Fashion', "Women's Clothing", "Men's Clothing"] },
    { icon: House, names: ['Home & Living', 'Kitchen & Dining', 'Home Décor Products'] },
    { icon: Sparkles, names: ['Beauty', 'Beauty & Personal Care'] },
    { icon: Volleyball, names: ['Sports', 'Sports & Fitness', 'Sports & Outdoors'] }
  ];

  let names = $state.raw<string[]>([]);
  let open = $state(false);
  let picker: HTMLDetailsElement;
  let trigger: HTMLElement;

  const shortcuts = $derived(shortcutGroups.flatMap(({ names: choices, icon }) => {
    const name = choices.find(choice => names.includes(choice));
    return name ? [{ icon, name }] : [];
  }));
  async function loadShortcuts(signal: AbortSignal) {
    const choices = shortcutGroups.flatMap(group => group.names).join('\n');
    try {
      const { items } = await api<{ items: { name: string }[] }>('/categories' + params({ names: choices }), 'GET', undefined, true, signal);
      if (!signal.aborted) names = items.map(item => item.name);
    } catch {
      // The category browser can still be opened if shortcuts are unavailable.
    }
  }

  function categoryLink(name: string) {
    return '/' + params({ category: name }) + '#catalog';
  }

  function dismissOutside(event: PointerEvent) {
    if (open && event.target instanceof Node && !picker.contains(event.target)) open = false;
  }

  function dismissOnEscape(event: KeyboardEvent) {
    if (open && event.key === 'Escape') {
      event.preventDefault();
      open = false;
      trigger.focus();
    }
  }

  onMount(() => {
    const controller = new AbortController();
    void loadShortcuts(controller.signal);
    return () => controller.abort();
  });
</script>

<svelte:window onpointerdown={dismissOutside} onkeydown={dismissOnEscape} />

<nav class="category-bar" aria-label="Shop categories">
  <div class="wrap category-nav">
    <details class="category-picker" bind:this={picker} bind:open>
      <summary bind:this={trigger}>
        <LayoutGrid size={16} />
        Categories
        <ChevronDown size={14} class="category-chevron" />
      </summary>
      {#if open}
        <div class="category-menu">
          <TaxonomyBrowser>
            {#snippet entry({ name })}
              <a class="category-link" href={categoryLink(name)} aria-current={name === category ? 'page' : undefined} onclick={() => open = false}>{name}</a>
            {/snippet}
          </TaxonomyBrowser>
        </div>
      {/if}
    </details>

    <div class="category-shortcuts">
      <a href="/" aria-current={storefrontHome ? 'page' : undefined}>All products</a>
      {#each shortcuts as entry (entry.name)}
        <a href={categoryLink(entry.name)} aria-current={entry.name === category ? 'page' : undefined}>
          <entry.icon size={16} />
          {entry.name}
        </a>
      {/each}
    </div>
  </div>
</nav>

<style>
  .category-bar { border-top: 1px solid #edf0ee; }
  .category-nav, .category-shortcuts {
    display: flex;
    align-items: center;
    gap: 5px;
  }
  .category-nav { min-height: 53px; padding-block: 5px; }
  .category-picker { position: relative; flex: none; }
  .category-picker > summary {
    display: flex;
    align-items: center;
    gap: 7px;
    list-style: none;
    margin: 0;
    padding: 8px 11px;
    border-radius: 8px;
    background: var(--mint);
  }
  .category-picker > summary::-webkit-details-marker { display: none; }
  .category-picker[open] :global(.category-chevron) { transform: rotate(180deg); }
  .category-shortcuts {
    min-width: 0;
    padding: 6px;
    overflow-x: auto;
    overscroll-behavior-x: contain;
    scroll-padding-inline: 6px;
    scrollbar-width: thin;
  }
  .category-shortcuts a {
    display: flex;
    align-items: center;
    gap: 6px;
    flex: none;
    border-radius: 8px;
    padding: 8px 11px;
    color: #435a50;
    font-weight: 600;
    white-space: nowrap;
  }
  .category-shortcuts a:hover, .category-link:hover, a[aria-current="page"] {
    color: var(--green);
    background: #e6f4ec;
  }
  .category-menu {
    position: absolute;
    z-index: 4;
    inset: calc(100% + 6px) auto auto 0;
    width: min(580px, calc(100vw - 34px));
    padding: 12px;
    border: 1px solid var(--line);
    border-radius: 12px;
    background: var(--paper);
    box-shadow: 0 12px 35px #091e1926;
  }
  .category-link {
    display: block;
    padding: 8px;
    border-radius: 7px;
    color: #435a50;
    overflow-wrap: anywhere;
  }
  .category-link[aria-current="page"] { color: var(--green); font-weight: 700; }

  @media (max-width: 1020px) {
    .category-shortcuts a { padding-inline: 8px; }
  }
  @media (max-width: 620px) {
    .category-nav { min-height: 44px; padding-block: 2px; }
    .category-picker > summary { gap: 5px; padding-inline: 8px; }
    .category-shortcuts { gap: 2px; }
    .category-shortcuts a { padding-inline: 6px; }
    .category-menu { width: min(580px, calc(100vw - 24px)); }
  }
  @media (max-width: 400px) {
    .category-shortcuts a :global(svg) { display: none; }
  }
</style>
