///<reference types="svelte" />
;
  import { tick, untrack, type Snippet } from 'svelte';
  import { api, downloadReturnMedia, label, message, money, params, type Row } from './api';
  import { CursorPager } from './cursor-pager.svelte';
;

  type Value = string | number | boolean | string[] | null;;;
  type Version = {
    id: string;
    record_id: number;
    valid_from: string;
    valid_until: string | null;
    snapshot: Record<string, Value>;
  };;
;type $$ComponentProps =  {
    path: string;
    title: string;
    kind?: string;
    revision: number;
    actions?: Snippet<[Row]>;
    anchor?: string;
  };function $$render() {
 const fields/*Ωignore_positionΩ*/ = (version: Version, baseline?: Version)/*Ωignore_startΩ*/: ReturnType<import('svelte').Snippet>/*Ωignore_endΩ*/ => { async ()/*Ωignore_positionΩ*/ => {
   { svelteHTML.createElement("dl", { "class":`snapshot-fields`,});
       for(let [field, value] of __sveltets_2_ensureArray(Object.entries(version.snapshot))){field;
       { svelteHTML.createElement("dt", {});fieldLabel(field); }
       { svelteHTML.createElement("dd", {});
        if(Array.isArray(value) && value.length){
           { svelteHTML.createElement("ul", {});
                for(let url of __sveltets_2_ensureArray(value)){let index = 1;index;
               { svelteHTML.createElement("li", {});
                if(url.startsWith('/api/return-media/')){
                   { svelteHTML.createElement("button", {   "type":`button`,"onclick":() => {
                    downloadError = '';
                    void downloadReturnMedia(url).catch(error => downloadError = message(error));
                  },});  index + 1; }
                }else{
                  url;
                }
               }
            }
           }
        }else{
          formatField(field, value);
        }
        if(baseline && JSON.stringify(value) !== JSON.stringify(baseline.snapshot[field])){
           { svelteHTML.createElement("small", { "class":`changed`,}); formatField(field, baseline.snapshot[field]); }
        }
       }
    }
   }
};return __sveltets_2_any(0)};


  let { path, title, kind, revision, actions, anchor }:/*Ωignore_startΩ*/$$ComponentProps/*Ωignore_endΩ*/ = $props();
  const dialogTitle = $props.id();

  const pager = new CursorPager<Version, string>();
  let current = $derived(pager.items[0]?.valid_until === null ? pager.items[0] : undefined);
  let selected = $state.raw<Version | null>(null);
  let dialog: HTMLDialogElement;
  let downloadError = $state('');
  let previous = $derived(selected && pager.items.find(version =>
    version.record_id === selected?.record_id && version.valid_until === selected.valid_from
    && version.id !== selected.id));

  function load(endpoint: string, category?: string) {
    return pager.reset((cursor, signal) => api(endpoint + params({ kind: category, cursor }), 'GET', undefined, true, signal));
  }

  $effect(() => {
    const endpoint = path;
    const category = kind;
    void revision;
    untrack(() => void load(endpoint, category));
    return () => pager.cancel();
  });

  const timestamps = new Intl.DateTimeFormat('en-ID', { dateStyle: 'medium', timeStyle: 'medium' });
  const formatTime = (value: string) => timestamps.format(new Date(value));
  const fieldLabels: Record<string, string> = {
    actor_id: 'Recorded actor ID', active: 'Shop access', admin: 'Administrator',
    updated_by: 'Updated by (user ID)', paid_by: 'Paid by (user ID)', deleted: 'Hidden',
    enabled: 'Available', grams: 'Weight', url: 'Tracking URL', media: 'Attachments',
    checkout_no: 'Checkout number', created_at: 'Created', updated_at: 'Recorded update',
  };
  const fieldLabel = (field: string) => fieldLabels[field]
    ?? label(field.replace(/_id$/, ' ID').replaceAll('_', ' '));
  const moneyFields = new Set(['price', 'subtotal', 'shipping', 'tax', 'total']);
  const booleanFields = new Set(['active', 'admin', 'deleted', 'enabled', 'guest', 'suspended']);
  function formatField(field: string, value: Value) {
    if (value === null || value === '' || (Array.isArray(value) && !value.length)) return '—';
    if (moneyFields.has(field)) return money(Number(value));
    if (booleanFields.has(field)) return value ? 'Yes' : 'No';
    if (field === 'status' || field === 'payment' || field === 'kind') return label(String(value));
    if (field.endsWith('_at') && typeof value === 'string') return formatTime(value.replace(' ', 'T') + 'Z');
    if (field === 'grams') return value + ' g';
    return String(value);
  }
  function summary(version: Version) {
    const row = version.snapshot;
    if (row.price != null) return [row.name, row.subvariant, money(Number(row.price)), row.stock + ' in stock', row.enabled ? '' : 'Disabled'].filter(Boolean).join(' · ');
    if (row.rating != null) return row.rating + '/5' + (row.deleted ? ' · Hidden' : '');
    if (row.payment) return label(String(row.payment)) + ' · ' + money(Number(row.total));
    if (row.status) return [row.name, label(String(row.status))].filter(Boolean).join(' · ');
    if (row.active != null) return row.active ? 'Active access' : 'Inactive access';
    if (row.suspended != null) return [row.name, row.suspended ? 'Suspended' : 'Active'].join(' · ');
    return row.name ?? 'Return evidence';
  }
  async function view(version: Version) {
    selected = version;
    downloadError = '';
    await tick();
    dialog.showModal();
  }
;
async () => {



if(actions && current){
   { svelteHTML.createElement("section", { "class":`panel section`,});
     { svelteHTML.createElement("div", { "class":`split`,});
       { svelteHTML.createElement("h2", {});current.snapshot.name || 'Current details'; }
       { svelteHTML.createElement("div", { "class":`actions`,});;__sveltets_2_ensureSnippet(actions({ ...current.snapshot, id: current.record_id })); }
     }
    ;__sveltets_2_ensureSnippet(fields(current));
   }
}

 { svelteHTML.createElement("section", {   "id":anchor,"class":`panel section`,});
   { svelteHTML.createElement("h2", {});title; }
  if(pager.loading && !pager.items.length){
     { svelteHTML.createElement("p", {   "class":`inline-empty`,"role":`status`,});  }
  } else if (!pager.items.length && !pager.error){
     { svelteHTML.createElement("p", { "class":`inline-empty`,});   }
  }

  if(pager.items.length){
     { svelteHTML.createElement("div", { "class":`table-scroll`,});
       { svelteHTML.createElement("table", { "aria-label":title,});
         { svelteHTML.createElement("thead", {}); { svelteHTML.createElement("tr", {}); { svelteHTML.createElement("th", { "scope":`col`,});  } { svelteHTML.createElement("th", { "scope":`col`,});  } { svelteHTML.createElement("th", { "scope":`col`,});  } { svelteHTML.createElement("th", { "scope":`col`,});  } { svelteHTML.createElement("th", { "scope":`col`,});  } } }
         { svelteHTML.createElement("tbody", {});
             for(let version of __sveltets_2_ensureArray(pager.items)){version.id;
             { svelteHTML.createElement("tr", {});
               { svelteHTML.createElement("td", {}); version.record_id; }
               { svelteHTML.createElement("td", {});summary(version); }
               { svelteHTML.createElement("td", {}); { svelteHTML.createElement("time", {   "datetime":version.valid_from,"title":version.valid_from,});formatTime(version.valid_from); } }
               { svelteHTML.createElement("td", {});
                if(version.valid_until){
                   { svelteHTML.createElement("time", {   "datetime":version.valid_until,"title":version.valid_until,});formatTime(version.valid_until); }
                }else{
                   { svelteHTML.createElement("span", { "class":`badge`,});  }
                }
               }
               { svelteHTML.createElement("td", { "class":`row-actions`,}); { svelteHTML.createElement("button", {   "type":`button`,"onclick":() => view(version),});  } }
             }
          }
         }
       }
     }
  }

  if(pager.error){
     { svelteHTML.createElement("p", {   "class":`error`,"role":`alert`,});pager.error; }
     { svelteHTML.createElement("button", {   "type":`button`,"onclick":() => pager.cursor ? pager.next() : load(path, kind),});  }
  } else if (pager.cursor){
     { svelteHTML.createElement("button", {     "type":`button`,"disabled":pager.loading,"onclick":() => pager.next(),});pager.loading ? 'Loading…' : 'Load older versions'; }
  }
 }

 { const $$_dialog0 = svelteHTML.createElement("dialog", {      "class":`dialog history-dialog`,"aria-labelledby":dialogTitle,"onclose":() => selected = null,});dialog = $$_dialog0;
  if(selected){
     { svelteHTML.createElement("div", { "class":`split`,});
       { svelteHTML.createElement("h2", { "id":dialogTitle,});   selected.record_id; }
       { svelteHTML.createElement("button", {   "type":`button`,"onclick":() => dialog.close(),});  }
     }
     { svelteHTML.createElement("p", { "class":`muted`,});
       { svelteHTML.createElement("time", { "datetime":selected.valid_from,});formatTime(selected.valid_from); }
      if(selected.valid_until){  { svelteHTML.createElement("time", { "datetime":selected.valid_until,});formatTime(selected.valid_until); }
      }else{ }
     }
    ;__sveltets_2_ensureSnippet(fields(selected, previous ?? undefined));
    if(downloadError){ { svelteHTML.createElement("p", {   "class":`error`,"role":`alert`,});downloadError; }}
  }
 }


};
return { props: {} as any as $$ComponentProps, exports: {}, bindings: __sveltets_$$bindings(''), slots: {}, events: {} }}
const RecordHistory__SvelteComponent_ = __sveltets_2_fn_component($$render());
/*Ωignore_startΩ*/type RecordHistory__SvelteComponent_ = ReturnType<typeof RecordHistory__SvelteComponent_>;
/*Ωignore_endΩ*/export default RecordHistory__SvelteComponent_;