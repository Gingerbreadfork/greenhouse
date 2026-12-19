import { mount } from 'svelte';
import './lib/styles/app.css';
import App from './App.svelte';
import { prefersDark } from './lib/store.svelte';

// Settled before the first paint; the stored preference takes over a moment
// later, once it has been read.
document.documentElement.dataset.theme = prefersDark() ? 'dark' : 'light';

// WebKit lets a selection that starts on unselectable text run on into text
// that can be selected, so one is only allowed to start on selectable text.
document.addEventListener('selectstart', (event) => {
  const node = event.target;
  const element = node instanceof Element ? node : node instanceof Node ? node.parentElement : null;
  if (!element) return;
  const style = getComputedStyle(element);
  if ((style.userSelect || style.webkitUserSelect) === 'none') event.preventDefault();
});

const target = document.getElementById('app');
if (!target) throw new Error('missing #app root');

export default mount(App, { target });
