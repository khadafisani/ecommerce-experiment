<script lang="ts">
  import { onMount } from 'svelte';
  import { ArrowUp } from '@lucide/svelte';

  let visible = $state(false);

  onMount(() => {
    const updateVisibility = () => {
      visible = window.scrollY > 480;
    };

    updateVisibility();
    window.addEventListener('scroll', updateVisibility, { passive: true });
    return () => window.removeEventListener('scroll', updateVisibility);
  });

  function scrollToTop() {
    window.scrollTo({ top: 0, behavior: 'smooth' });
  }
</script>

{#if visible}
  <button class="scroll-to-top" type="button" aria-label="Back to top" title="Back to top" onclick={scrollToTop}>
    <ArrowUp size={19} strokeWidth={2.4} />
  </button>
{/if}

<style>
  .scroll-to-top {
    position: fixed;
    z-index: 10;
    right: max(18px, calc((100vw - 1260px) / 2 - 24px));
    bottom: max(18px, env(safe-area-inset-bottom));
    width: 44px;
    height: 44px;
    min-height: 44px;
    padding: 0;
    border: 1px solid #b9d9ca;
    border-radius: 50%;
    background: var(--green);
    color: #fff;
    box-shadow: 0 8px 24px #091e1930;
  }

  .scroll-to-top:hover {
    background: var(--deep);
    color: #fff;
  }

  @media (max-width: 620px) {
    .scroll-to-top {
      right: 12px;
      bottom: max(12px, env(safe-area-inset-bottom));
    }
  }
</style>
