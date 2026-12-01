import { BookOpen, Headphones, House, Laptop, Package, Shirt, Smartphone, Sparkles, Utensils, Volleyball } from '@lucide/svelte';

export const categoryIcons = {
  headphones: { label: 'Headphones', component: Headphones },
  shirt: { label: 'Shirt', component: Shirt },
  house: { label: 'House', component: House },
  sparkles: { label: 'Sparkles', component: Sparkles },
  volleyball: { label: 'Volleyball', component: Volleyball },
  laptop: { label: 'Laptop', component: Laptop },
  smartphone: { label: 'Phone', component: Smartphone },
  utensils: { label: 'Utensils', component: Utensils },
  book_open: { label: 'Book', component: BookOpen },
  package: { label: 'Package', component: Package },
};

export type CategoryShortcut = {
  category_id: number;
  name: string;
  icon: keyof typeof categoryIcons;
};
