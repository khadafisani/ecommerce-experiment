///<reference types="svelte" />
;
  import { onMount } from 'svelte';
  import { ChevronDown, LayoutGrid } from '@lucide/svelte';
  import { api, params } from './api';
  import { categoryIcons, type CategoryShortcut } from './category-shortcuts';
  import TaxonomyBrowser from './TaxonomyBrowser.svelte';

;type $$ComponentProps =  { category: string | null; storefrontHome: boolean };function $$render() {


  let { category, storefrontHome }:/*Ωignore_startΩ*/$$ComponentProps/*Ωignore_endΩ*/ = $props();

  let shortcuts = $state.raw<CategoryShortcut[]>([]);
  let open = $state(false);
  let picker: HTMLDetailsElement;
  let trigger: HTMLElement;

  async function loadShortcuts(signal: AbortSignal) {
    try {
      const { items } = await api<{ items: CategoryShortcut[] }>('/category-shortcuts', 'GET', undefined, false, signal);
      if (!signal.aborted) shortcuts = items;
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
;
async () => {

 { svelteHTML.createElement("svelte:window", {    "onpointerdown":dismissOutside,"onkeydown":dismissOnEscape,});}

 { svelteHTML.createElement("nav", {   "class":`category-bar`,"aria-label":`Shop categories`,});
   { svelteHTML.createElement("div", { "class":`wrap category-nav`,});
     { const $$_details2 = svelteHTML.createElement("details", {   "class":`category-picker`,"bind:open":open,});picker = $$_details2;/*Ωignore_startΩ*/() => open = __sveltets_2_any(null);/*Ωignore_endΩ*/
       { const $$_summary3 = svelteHTML.createElement("summary", { });trigger = $$_summary3;
         { const $$_dirGtuoyaL4C = __sveltets_2_ensureComponent(LayoutGrid); new $$_dirGtuoyaL4C({ target: __sveltets_2_any(), props: {  "size":16,}});}
        
         { const $$_nwoDnorvehC4C = __sveltets_2_ensureComponent(ChevronDown); new $$_nwoDnorvehC4C({ target: __sveltets_2_any(), props: {    "size":14,"class":`category-chevron`,}});}
       }
      if(open){
         { svelteHTML.createElement("div", { "class":`category-menu`,});
           { const $$_resworBymonoxaT4C = __sveltets_2_ensureComponent(TaxonomyBrowser); const $$_resworBymonoxaT4 = new $$_resworBymonoxaT4C({ target: __sveltets_2_any(), props: {entry:({ name }) => { async ()/*Ωignore_positionΩ*/ => {
               { svelteHTML.createElement("a", {       "class":`category-link`,"href":categoryLink(name),"aria-current":name === category ? 'page' : undefined,"onclick":() => open = false,});name; }
            };return __sveltets_2_any(0)},}});/*Ωignore_startΩ*/const {entry} = $$_resworBymonoxaT4.$$prop_def;/*Ωignore_endΩ*/
            
           TaxonomyBrowser}
         }
      }
     }

     { svelteHTML.createElement("div", { "class":`category-shortcuts`,});
       { svelteHTML.createElement("a", {   "href":`/`,"aria-current":storefrontHome ? 'page' : undefined,});  }
         for(let entry of __sveltets_2_ensureArray(shortcuts)){entry.category_id;
        const Icon = categoryIcons[entry.icon]?.component;
         { svelteHTML.createElement("a", {   "href":categoryLink(entry.name),"aria-current":entry.name === category ? 'page' : undefined,});
          if(Icon){ { const $$_nocI4C = __sveltets_2_ensureComponent(Icon); new $$_nocI4C({ target: __sveltets_2_any(), props: {  "size":16,}});}}
          entry.name;
         }
      }
     }
   }
 }


};
return { props: {} as any as $$ComponentProps, exports: {}, bindings: __sveltets_$$bindings(''), slots: {}, events: {} }}
const CategoryNav__SvelteComponent_ = __sveltets_2_fn_component($$render());
/*Ωignore_startΩ*/type CategoryNav__SvelteComponent_ = ReturnType<typeof CategoryNav__SvelteComponent_>;
/*Ωignore_endΩ*/export default CategoryNav__SvelteComponent_;