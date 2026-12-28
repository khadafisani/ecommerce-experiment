<script lang="ts">
  let { count = 8 }: { count?: number } = $props();
</script>

<div class="product-grid skeleton-grid" role="status" aria-label="Loading products">
  {#each Array.from({ length: count }) as _, index (index)}
    <div class="skeleton-card" aria-hidden="true">
      <div class="skeleton-block skeleton-image"></div>
      <div class="skeleton-block skeleton-line short"></div>
      <div class="skeleton-block skeleton-line"></div>
      <div class="skeleton-block skeleton-line price"></div>
    </div>
  {/each}
</div>

<style>
  .skeleton-card { min-width: 0; padding-bottom: 12px; }
  .skeleton-block { background: linear-gradient(90deg, #edf1ee 25%, #f7f9f7 45%, #edf1ee 65%); background-size: 220% 100%; animation: shimmer 1.25s ease-in-out infinite; border-radius: 4px; }
  .skeleton-image { aspect-ratio: 1 / 1; border-radius: 7px; margin-bottom: 11px; }
  .skeleton-line { height: 11px; width: 78%; margin: 8px 4px; }
  .skeleton-line.short { width: 42%; height: 9px; }
  .skeleton-line.price { width: 32%; height: 13px; margin-top: 12px; }
  @keyframes shimmer { to { background-position: -220% 0; } }
  @media (prefers-reduced-motion: reduce) { .skeleton-block { animation: none; } }
</style>
