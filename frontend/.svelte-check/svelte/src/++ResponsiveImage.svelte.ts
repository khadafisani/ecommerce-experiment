///<reference types="svelte" />
;
  const tiers = ['sm', 'md', 'lg', 'xlg'] as const;
  const uploadDensities = {
    thumbnail: ['sm'],
    card: ['sm', 'md', 'lg'],
    detail: ['md', 'xlg'],
  } as const;

  function staticWidths(src: string) {
    if (src === '/catalog/hero.jpg') return [320, 640, 960, 1200];
    if (/^\/catalog\/(bag|beauty|coffee|headphones|lamp|mug|running|sneakers)\.jpg$/.test(src)) return [160, 320, 480, 580];
    if (/^\/payment\/(bca|bri|mandiri|qris)\.svg$/.test(src)) return [96, 192, 288, 384];
  }

  function variant(src: string, tier: typeof tiers[number]) {
    return `${src.slice(0, src.lastIndexOf('.'))}-${tier}.avif`;
  }
;;
;type $$ComponentProps =  {
    src: string;
    alt: string;
    sizes: string;
    class?: string;
    uploadSize?: keyof typeof uploadDensities;
    loading?: 'lazy' | 'eager';
    fetchpriority?: 'high' | 'low' | 'auto';
  };function $$render() {

  let {
    src, alt, sizes, class: className, uploadSize = 'card', loading = 'lazy', fetchpriority,
  }:/*Ωignore_startΩ*/$$ComponentProps/*Ωignore_endΩ*/ = $props();

  const staticSrcset = $derived(staticWidths(src)?.map((width, index) => `${variant(src, tiers[index])} ${width}w`).join(', '));
  const uploaded = $derived(/^\/uploads\/[a-f0-9]{8}(?:-[a-f0-9]{4}){3}-[a-f0-9]{12}\.avif$/i.test(src));
  const uploadTiers = $derived(uploadDensities[uploadSize]);
  const uploadSrcset = $derived(uploaded && uploadTiers.length > 1
    ? uploadTiers.map((tier, index) => `${variant(src, tier)} ${index + 1}x`).join(', ')
    : undefined);
;
async () => {



if(staticSrcset){
   { svelteHTML.createElement("picture", {});
     { svelteHTML.createElement("source", {     "type":`image/avif`,"srcset":staticSrcset,sizes,});}
     { svelteHTML.createElement("img", {      src,alt,loading,fetchpriority,"class":className,});}
   }
}else{
   { svelteHTML.createElement("img", {         "src":uploaded ? variant(src, uploadTiers[0]) : src,"srcset":uploadSrcset,alt,loading,fetchpriority,"class":className,});}
}


};
return { props: {} as any as $$ComponentProps, exports: {}, bindings: __sveltets_$$bindings(''), slots: {}, events: {} }}
const ResponsiveImage__SvelteComponent_ = __sveltets_2_fn_component($$render());
/*Ωignore_startΩ*/type ResponsiveImage__SvelteComponent_ = ReturnType<typeof ResponsiveImage__SvelteComponent_>;
/*Ωignore_endΩ*/export default ResponsiveImage__SvelteComponent_;