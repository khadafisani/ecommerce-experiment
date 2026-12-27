///<reference types="svelte" />
;
  import { onMount, type Snippet } from 'svelte';
  import { Search } from '@lucide/svelte';
  import { api, params } from './api';
  import { CursorPager } from './cursor-pager.svelte';
;

  type TaxonomyItem = { id: number; name: string };;
;type $$ComponentProps =  {
    chooseKind?: boolean;
    entry?: Snippet<[TaxonomyItem]>;
  };function $$render() {


  let { chooseKind = false, entry }:/*Ωignore_startΩ*/$$ComponentProps/*Ωignore_endΩ*/ = $props();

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
;
async () => {

 { svelteHTML.createElement("div", { "class":`filters`,});
  if(chooseKind){
     { svelteHTML.createElement("select", {     "aria-label":`Taxonomy type`,"value":kind,"onchange":(event) => {
      kind = event.currentTarget.value === 'brand' ? 'brand' : 'category';
      load();
    },});
       { svelteHTML.createElement("option", { "value":`category`,});  }
       { svelteHTML.createElement("option", { "value":`brand`,});  }
     }
  }
   { svelteHTML.createElement("label", { "class":`search-field`,});
     { const $$_hcraeS2C = __sveltets_2_ensureComponent(Search); new $$_hcraeS2C({ target: __sveltets_2_any(), props: {  "size":17,}});}
     { svelteHTML.createElement("input", {              "type":`search`,"aria-label":'Filter ' + label,"placeholder":'Filter ' + label,"maxlength":120,"value":search,"oninput":queueSearch,"oncompositionend":queueSearch,});}
   }
 }

 { svelteHTML.createElement("div", {     "class":`alphabet`,"role":`group`,"aria-label":'Browse ' + label + ' by first letter',});
   { svelteHTML.createElement("button", {     "type":`button`,"aria-pressed":!letter,"onclick":() => chooseLetter(''),});  }
     for(let initial of __sveltets_2_ensureArray(alphabet)){initial;
     { svelteHTML.createElement("button", {     "type":`button`,"aria-pressed":letter === initial,"onclick":() => chooseLetter(initial),});initial; }
  }
 }

 { const $$_div0 = svelteHTML.createElement("div", {  "class":`results`,});results = $$_div0;
  if(searchQueued || (pager.loading && !pager.items.length)){
     { svelteHTML.createElement("p", {   "class":`status`,"role":`status`,}); label;  }
  } else if (pager.error && !pager.items.length){
     { svelteHTML.createElement("p", {   "class":`status`,"role":`status`,});   label;  }
     { svelteHTML.createElement("button", {   "type":`button`,"onclick":load,});  }
  } else if (groups.length){
       for(let [initial, items] of __sveltets_2_ensureArray(groups)){initial;
       { svelteHTML.createElement("div", { "class":`group`,});
         { svelteHTML.createElement("h2", { "class":`letter`,}); { svelteHTML.createElement("span", {});initial; } }
         { svelteHTML.createElement("ul", { "aria-label":initial === '#' ? 'Other ' + label : label + ' starting with ' + initial,});
             for(let item of __sveltets_2_ensureArray(items)){item.id;
             { svelteHTML.createElement("li", {});if(entry){;__sveltets_2_ensureSnippet(entry(item));}else{ { svelteHTML.createElement("span", {});item.name; }} }
          }
         }
       }
    }
  }else{
     { svelteHTML.createElement("p", {   "class":`status`,"role":`status`,});  label;  }
  }
 }

if(!searchQueued && pager.cursor !== null){
   { svelteHTML.createElement("div", { "class":`more-results`,});
    if(pager.error){ { svelteHTML.createElement("p", {   "class":`status`,"role":`status`,});    label;  }}
     { svelteHTML.createElement("button", {     "type":`button`,"aria-disabled":pager.loading,"onclick":() => pager.next(),});
      pager.loading ? 'Loading more…' : pager.error ? 'Try again' : 'Show more';
     }
   }
}


};
return { props: {} as any as $$ComponentProps, exports: {}, bindings: __sveltets_$$bindings(''), slots: {}, events: {} }}
const TaxonomyBrowser__SvelteComponent_ = __sveltets_2_fn_component($$render());
/*Ωignore_startΩ*/type TaxonomyBrowser__SvelteComponent_ = ReturnType<typeof TaxonomyBrowser__SvelteComponent_>;
/*Ωignore_endΩ*/export default TaxonomyBrowser__SvelteComponent_;