<script lang="ts">
  import { ArrowUpRight, Store } from '@lucide/svelte';
  import { money, searchHitPath, type Row } from './api';
  import ProductInitials from './ProductInitials.svelte';
  import ResponsiveImage from './ResponsiveImage.svelte';
  import SearchKindBadge from './SearchKindBadge.svelte';
  let { items, showKinds = false, deferOffscreen = false }: { items: Row[]; showKinds?: boolean; deferOffscreen?: boolean } = $props();
</script>
<div class={deferOffscreen ? 'product-grid defer-offscreen' : 'product-grid'}>
  {#each items as product ((product.kind ?? 'product') + '-' + product.id)}
    <a class="product-card" href={searchHitPath({kind: product.kind ?? 'product', id: product.id, name: product.name})}>
      <div class={product.kind === 'shop' ? 'product-image shop-result' : 'product-image'}>
        {#if product.kind === 'shop'}<Store size={42} aria-hidden="true"/>
        {:else if product.image}
          <ResponsiveImage src={product.image} alt={product.name}
            sizes="(max-width: 620px) calc(50vw - 17px), (max-width: 900px) calc(25vw - 16px), (max-width: 1320px) calc(25vw - 28px), 302px" />
        {:else}<ProductInitials name={product.name}/>{/if}
        {#if showKinds}<SearchKindBadge kind={product.kind === 'shop' ? 'shop' : 'product'}/>{/if}
        <span class="product-arrow"><ArrowUpRight size={17}/></span>
      </div>
      <div class="product-info">
        {#if product.kind !== 'shop'}<small><Store size={13}/> {product.shop}</small>{/if}
        <strong>{product.name}</strong>
        {#if product.kind !== 'shop'}<b>{money(product.lowest_price)}</b>{/if}
      </div>
    </a>
  {/each}
</div>

<style>
  .defer-offscreen :global(.product-card) {
    content-visibility: auto;
    contain-intrinsic-size: auto 320px;
  }
</style>
