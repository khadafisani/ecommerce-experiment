<script lang="ts">
  import { onMount, type Snippet } from 'svelte';
  import { Search } from '@lucide/svelte';
  import { api, params } from './api';
  import { CursorPager } from './cursor-pager.svelte';

  type TaxonomyItem = { id: number; name: string };
  let { chooseKind = false, entry }: {
    chooseKind?: boolean;
    entry?: Snippet<[TaxonomyItem]>;
  } = $props();

  const alphabet = [...'ABCDEFGHIJKLMNOPQRSTUVWXYZ'];
  const pager = new CursorPager<TaxonomyItem, string>();
  let kind = $state<'category' | 'brand'>('category');
  let letter = $state('');
  let search = $state('');
  let searchQueued = $state(false);
  let timer: ReturnType<typeof setTimeout> | undefined;
  let results: HTMLDivElement;
  const label = $derived(kind === 'category' ? 'categories' : 'brands');
  const groups = $derived.by(() => {
    const byLetter = new Map<string, TaxonomyItem[]>();
    for (const item of pager.items) {
      const initial = item.name.trim().normalize('NFD').match(/^\p{L}/u)?.[0].toUpperCase() ?? '#';
      const group = byLetter.get(initial);
      if (group) group.push(item);
      else byLetter.set(initial, [item]);
    }
    return [...byLetter];
  });

  function load() {
    clearTimeout(timer);
    searchQueued = false;
    results.scrollTop = 0;
    const filters = { kind: kind === 'brand' ? kind : null, letter, q: search.trim() };
    void pager.reset((cursor, signal) =>
      api('/categories' + params({ ...filters, cursor }), 'GET', undefined, true, signal)
    );
  }

  function queueSearch(event: Event & { currentTarget: HTMLInputElement }) {
    if (event instanceof InputEvent && event.isComposing) return;
    search = event.currentTarget.value;
    clearTimeout(timer);
    pager.cancel();
    searchQueued = true;
    timer = setTimeout(load, 250);
  }

  function chooseLetter(value: string) {
    if (letter === value) return;
    letter = value;
    load();
  }

  onMount(() => {
    load();
    return () => {
      clearTimeout(timer);
      pager.cancel();
    };
  });
</script>

<div class="filters">
  {#if chooseKind}
    <select aria-label="Taxonomy type" value={kind} onchange={(event) => {
      kind = event.currentTarget.value === 'brand' ? 'brand' : 'category';
      load();
    }}>
      <option value="category">Categories</option>
      <option value="brand">Brands</option>
    </select>
  {/if}
  <label class="search-field">
    <Search size={17} />
    <input type="search" aria-label={'Filter ' + label} placeholder={'Filter ' + label}
      maxlength="120" value={search} oninput={queueSearch} oncompositionend={queueSearch} />
  </label>
</div>

<div class="alphabet" role="group" aria-label={'Browse ' + label + ' by first letter'}>
  <button type="button" aria-pressed={!letter} onclick={() => chooseLetter('')}>All</button>
  {#each alphabet as initial (initial)}
    <button type="button" aria-pressed={letter === initial} onclick={() => chooseLetter(initial)}>{initial}</button>
  {/each}
</div>

<div class="results" bind:this={results}>
  {#if searchQueued || (pager.loading && !pager.items.length)}
    <p class="status" role="status">Loading {label}…</p>
  {:else if pager.error && !pager.items.length}
    <p class="status" role="status">Could not load {label}.</p>
    <button type="button" onclick={load}>Try again</button>
  {:else if groups.length}
    {#each groups as [initial, items] (initial)}
      <div class="group">
        <h2 class="letter"><span>{initial}</span></h2>
        <ul aria-label={initial === '#' ? 'Other ' + label : label + ' starting with ' + initial}>
          {#each items as item (item.id)}
            <li>{#if entry}{@render entry(item)}{:else}<span>{item.name}</span>{/if}</li>
          {/each}
        </ul>
      </div>
    {/each}
  {:else}
    <p class="status" role="status">No matching {label}.</p>
  {/if}
</div>

{#if !searchQueued && pager.cursor !== null}
  <div class="more-results">
    {#if pager.error}<p class="status" role="status">Could not load more {label}.</p>{/if}
    <button type="button" aria-disabled={pager.loading} onclick={() => pager.next()}>
      {pager.loading ? 'Loading more…' : pager.error ? 'Try again' : 'Show more'}
    </button>
  </div>
{/if}

<style>
  .filters { display: flex; gap: 6px; flex-wrap: wrap; }
  .search-field {
    display: flex;
    flex: 1;
    min-width: 140px;
    align-items: center;
    gap: 7px;
    padding-inline: 10px;
    border: 1px solid var(--line);
    border-radius: 8px;
    background: #f4f7f5;
    color: var(--muted);
  }
  .search-field:focus-within { outline: 2px solid #52a793; outline-offset: 2px; }
  .search-field input {
    width: 100%;
    min-width: 0;
    padding-inline: 0;
    border: 0;
    outline: none;
    background: transparent;
  }
  .alphabet { display: flex; flex-wrap: wrap; gap: 3px; margin-block: 10px 6px; }
  .alphabet button { min-width: 27px; min-height: 27px; padding: 2px 5px; border-radius: 6px; }
  .alphabet button[aria-pressed="true"] { background: var(--green); border-color: var(--green); color: white; }
  .results {
    max-height: min(44dvh, 340px);
    overflow-y: auto;
    overscroll-behavior: contain;
    padding: 3px;
  }
  .group + .group { margin-top: 8px; }
  .letter { display: flex; align-items: center; gap: 9px; margin: 0; padding: 4px; }
  .letter span {
    display: grid;
    place-items: center;
    min-width: 30px;
    min-height: 30px;
    padding-inline: 4px;
    border-radius: 7px;
    background: var(--mint);
    color: var(--green);
    font-size: 17px;
    letter-spacing: normal;
  }
  .letter::after { content: ''; flex: 1; height: 1px; background: var(--line); }
  ul { display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); gap: 3px 7px; margin: 0; padding: 0; list-style: none; }
  li { color: #435a50; overflow-wrap: anywhere; }
  li > span { display: block; padding: 8px; }
  .status { color: var(--muted); margin: 4px; }
  .more-results { margin-top: 8px; }
</style>
