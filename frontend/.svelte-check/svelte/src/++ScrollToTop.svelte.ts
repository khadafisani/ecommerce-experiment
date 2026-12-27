///<reference types="svelte" />
;
  import { onMount } from 'svelte';
  import { ArrowUp } from '@lucide/svelte';
function $$render() {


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
;
async () => {

if(visible){
   { svelteHTML.createElement("button", {         "class":`scroll-to-top`,"type":`button`,"aria-label":`Back to top`,"title":`Back to top`,"onclick":scrollToTop,});
     { const $$_pUworrA1C = __sveltets_2_ensureComponent(ArrowUp); new $$_pUworrA1C({ target: __sveltets_2_any(), props: {    "size":19,"strokeWidth":2.4,}});}
   }
}


};
return { props: {} as Record<string, never>, exports: {}, bindings: __sveltets_$$bindings(''), slots: {}, events: {} }}
const ScrollToTop__SvelteComponent_ = __sveltets_2_fn_component($$render());
/*Ωignore_startΩ*/type ScrollToTop__SvelteComponent_ = ReturnType<typeof ScrollToTop__SvelteComponent_>;
/*Ωignore_endΩ*/export default ScrollToTop__SvelteComponent_;