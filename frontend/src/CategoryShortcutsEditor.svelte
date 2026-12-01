<script lang="ts">
  import { onMount } from 'svelte';
  import { ArrowDown, ArrowUp, X } from '@lucide/svelte';
  import { api, message } from './api';
  import { categoryIcons, type CategoryShortcut } from './category-shortcuts';
  import TaxonomyBrowser from './TaxonomyBrowser.svelte';

  type Category = { id: number; name: string };
  type Popularity = Category & { units: number };
  const path = '/admin/category-shortcuts';
  const limit = 12;
  const formatter = new Intl.NumberFormat();
  const lifetime = new AbortController();
  let items = $state.raw<CategoryShortcut[]>([]);
  let popularity = $state.raw<Popularity[]>([]);
  let saved = $state<CategoryShortcut[]>([]);
  let loading = $state(true);
  let loaded = $state(false);
  let saving = $state(false);
  let pickerOpen = $state(false);
  let error = $state('');
  let notice = $state('');
  let dirty = $derived(JSON.stringify(items) !== JSON.stringify(saved));

  async function load() {
    loading = true;
    error = '';
    try {
      const result = await api<{ items: CategoryShortcut[]; popularity: Popularity[] }>(path, 'GET', undefined, true, lifetime.signal);
      items = result.items;
      saved = result.items;
      popularity = result.popularity;
      loaded = true;
    } catch (e) {
      if (!lifetime.signal.aborted) error = message(e);
    } finally {
      loading = false;
    }
  }

  onMount(() => {
    void load();
    return () => lifetime.abort();
  });

  function add(category: Category) {
    items = [...items, { category_id: category.id, name: category.name, icon: 'package' }];
    pickerOpen = false;
  }

  function move(from: number, to: number) {
    const next = [...items];
    next.splice(to, 0, next.splice(from, 1)[0]);
    items = next;
  }

  async function save() {
    saving = true;
    error = '';
    notice = '';
    try {
      await api(path, 'PUT', { items: items.map(({ category_id, icon }) => ({ category_id, icon })) }, true, lifetime.signal);
      saved = items;
      notice = 'Category shortcuts saved.';
    } catch (e) {
      if (!lifetime.signal.aborted) error = message(e);
    } finally {
      saving = false;
    }
  }
</script>

{#if error}<p class="error" role="alert">{error}</p>{/if}
{#if loading}
  <p role="status">Loading category shortcuts…</p>
{:else if !loaded}
  <button type="button" onclick={load}>Try again</button>
{:else}
  <section class="panel">
    <h2>Storefront navigation</h2>
    {#if !items.length}<p>No category shortcuts selected.</p>{/if}
    <ol class="shortcut-list">
      {#each items as item, index (item.category_id)}
        {@const Icon = categoryIcons[item.icon].component}
        <li>
          <span class="category"><Icon size={18} /> {item.name}</span>
          <div class="shortcut-actions">
            <select aria-label={'Icon for ' + item.name} value={item.icon} disabled={saving}
              onchange={(event) => {
                const icon = event.currentTarget.value as CategoryShortcut['icon'];
                items = items.map((entry) => entry.category_id === item.category_id ? { ...entry, icon } : entry);
              }}>
              {#each Object.entries(categoryIcons) as [value, option] (value)}
                <option {value}>{option.label}</option>
              {/each}
            </select>
            <button type="button" aria-label={'Move ' + item.name + ' up'} disabled={saving || index === 0} onclick={() => move(index, index - 1)}><ArrowUp size={16} /></button>
            <button type="button" aria-label={'Move ' + item.name + ' down'} disabled={saving || index === items.length - 1} onclick={() => move(index, index + 1)}><ArrowDown size={16} /></button>
            <button type="button" aria-label={'Remove ' + item.name} disabled={saving} onclick={() => items = items.filter((entry) => entry.category_id !== item.category_id)}><X size={16} /></button>
          </div>
        </li>
      {/each}
    </ol>
    <div class="shortcut-actions">
      <button type="button" disabled={saving || items.length >= limit} aria-expanded={pickerOpen} onclick={() => pickerOpen = !pickerOpen}>{pickerOpen ? 'Close picker' : 'Add category'}</button>
      <button type="button" class="primary" disabled={saving || !dirty} onclick={save}>{saving ? 'Saving…' : 'Save shortcuts'}</button>
    </div>
    {#if notice && !dirty}<p class="feedback" role="status">{notice}</p>{/if}
    {#if pickerOpen}
      <div class="section">
        <TaxonomyBrowser>
          {#snippet entry(category)}
            <button type="button" disabled={saving || items.length >= limit || items.some((item) => item.category_id === category.id)} onclick={() => add(category)}>{category.name}</button>
          {/snippet}
        </TaxonomyBrowser>
      </div>
    {/if}
  </section>
  <section class="panel section">
    <h2>Most popular categories</h2>
    <p>Units ordered in paid checkouts over the last 30 days.</p>
    {#if popularity.length}
      <ol class="shortcut-list">
        {#each popularity as category (category.id)}
          <li><span>{category.name}</span><span>{formatter.format(category.units)}</span></li>
        {/each}
      </ol>
    {:else}
      <p>No category sales in this period.</p>
    {/if}
  </section>
{/if}

<style>
  .shortcut-list { list-style: none; padding: 0; }
  .shortcut-list li { display: flex; align-items: center; justify-content: space-between; flex-wrap: wrap; gap: 8px; padding: 8px 0; border-bottom: 1px solid var(--line); }
  .category, .shortcut-actions { display: flex; align-items: center; flex-wrap: wrap; gap: 8px; }
</style>
