///<reference types="svelte" />
;
  import { onMount } from 'svelte';
  import { ArrowDown, ArrowUp, X } from '@lucide/svelte';
  import { api, message } from './api';
  import { categoryIcons, type CategoryShortcut } from './category-shortcuts';
  import TaxonomyBrowser from './TaxonomyBrowser.svelte';
function $$render() {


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
;
async () => {

if(error){ { svelteHTML.createElement("p", {   "class":`error`,"role":`alert`,});error; }}
if(loading){
   { svelteHTML.createElement("p", { "role":`status`,});   }
} else if (!loaded){
   { svelteHTML.createElement("button", {   "type":`button`,"onclick":load,});  }
}else{
   { svelteHTML.createElement("section", { "class":`panel`,});
     { svelteHTML.createElement("h2", {});  }
    if(!items.length){ { svelteHTML.createElement("p", {});    }}
     { svelteHTML.createElement("ol", { "class":`shortcut-list`,});
          for(let item of __sveltets_2_ensureArray(items)){let index = 1;item.category_id;
        const Icon = categoryIcons[item.icon].component;
         { svelteHTML.createElement("li", {});
           { svelteHTML.createElement("span", { "class":`category`,}); { const $$_nocI4C = __sveltets_2_ensureComponent(Icon); new $$_nocI4C({ target: __sveltets_2_any(), props: {  "size":18,}});} item.name; }
           { svelteHTML.createElement("div", { "class":`shortcut-actions`,});
             { svelteHTML.createElement("select", {       "aria-label":'Icon for ' + item.name,"value":item.icon,"disabled":saving,"onchange":(event) => {
                const icon = event.currentTarget.value as CategoryShortcut['icon'];
                items = items.map((entry) => entry.category_id === item.category_id ? { ...entry, icon } : entry);
              },});
                 for(let [value, option] of __sveltets_2_ensureArray(Object.entries(categoryIcons))){value;
                 { svelteHTML.createElement("option", {value,});option.label; }
              }
             }
             { svelteHTML.createElement("button", {       "type":`button`,"aria-label":'Move ' + item.name + ' up',"disabled":saving || index === 0,"onclick":() => move(index, index - 1),}); { const $$_pUworrA5C = __sveltets_2_ensureComponent(ArrowUp); new $$_pUworrA5C({ target: __sveltets_2_any(), props: {  "size":16,}});} }
             { svelteHTML.createElement("button", {       "type":`button`,"aria-label":'Move ' + item.name + ' down',"disabled":saving || index === items.length - 1,"onclick":() => move(index, index + 1),}); { const $$_nwoDworrA5C = __sveltets_2_ensureComponent(ArrowDown); new $$_nwoDworrA5C({ target: __sveltets_2_any(), props: {  "size":16,}});} }
             { svelteHTML.createElement("button", {       "type":`button`,"aria-label":'Remove ' + item.name,"disabled":saving,"onclick":() => items = items.filter((entry) => entry.category_id !== item.category_id),}); { const $$_X5C = __sveltets_2_ensureComponent(X); new $$_X5C({ target: __sveltets_2_any(), props: {  "size":16,}});} }
           }
         }
      }
     }
     { svelteHTML.createElement("div", { "class":`shortcut-actions`,});
       { svelteHTML.createElement("button", {       "type":`button`,"disabled":saving || items.length >= limit,"aria-expanded":pickerOpen,"onclick":() => pickerOpen = !pickerOpen,});pickerOpen ? 'Close picker' : 'Add category'; }
       { svelteHTML.createElement("button", {       "type":`button`,"class":`primary`,"disabled":saving || !dirty,"onclick":save,});saving ? 'Saving…' : 'Save shortcuts'; }
     }
    if(notice && !dirty){ { svelteHTML.createElement("p", {   "class":`feedback`,"role":`status`,});notice; }}
    if(pickerOpen){
       { svelteHTML.createElement("div", { "class":`section`,});
         { const $$_resworBymonoxaT2C = __sveltets_2_ensureComponent(TaxonomyBrowser); const $$_resworBymonoxaT2 = new $$_resworBymonoxaT2C({ target: __sveltets_2_any(), props: {entry:(category) => { async ()/*Ωignore_positionΩ*/ => {
             { svelteHTML.createElement("button", {     "type":`button`,"disabled":saving || items.length >= limit || items.some((item) => item.category_id === category.id),"onclick":() => add(category),});category.name; }
          };return __sveltets_2_any(0)},}});/*Ωignore_startΩ*/const {entry} = $$_resworBymonoxaT2.$$prop_def;/*Ωignore_endΩ*/
          
         TaxonomyBrowser}
       }
    }
   }
   { svelteHTML.createElement("section", { "class":`panel section`,});
     { svelteHTML.createElement("h2", {});   }
     { svelteHTML.createElement("p", {});          }
    if(popularity.length){
       { svelteHTML.createElement("ol", { "class":`shortcut-list`,});
           for(let category of __sveltets_2_ensureArray(popularity)){category.id;
           { svelteHTML.createElement("li", {}); { svelteHTML.createElement("span", {});category.name; } { svelteHTML.createElement("span", {});formatter.format(category.units); } }
        }
       }
    }else{
       { svelteHTML.createElement("p", {});      }
    }
   }
}


};
return { props: {} as Record<string, never>, exports: {}, bindings: __sveltets_$$bindings(''), slots: {}, events: {} }}
const CategoryShortcutsEditor__SvelteComponent_ = __sveltets_2_fn_component($$render());
/*Ωignore_startΩ*/type CategoryShortcutsEditor__SvelteComponent_ = ReturnType<typeof CategoryShortcutsEditor__SvelteComponent_>;
/*Ωignore_endΩ*/export default CategoryShortcutsEditor__SvelteComponent_;