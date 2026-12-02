import { StrictMode } from 'react'
import { createRoot } from 'react-dom/client'
import { installNativeFeel } from '@/utils/native-feel'
import { applySurfaceVisible } from '@/utils/playback-sync'
import './index.css'

const path = globalThis.location.pathname;

let surface = 'main';
if (path === '/marquee') {
  surface = 'marquee';
} else if (path === '/karaoke') {
  surface = 'karaoke';
} else if (path === '/settings') {
  surface = 'settings';
}

if (surface !== 'settings') applySurfaceVisible(false);

// Each WebView only needs its own view. Avoid evaluating the main-window
// editor, settings and overlay modules (and their CSS) in every window.
const loadView = surface === 'marquee' ? () => import('./views/marquee')
  : surface === 'karaoke' ? () => import('./views/karaoke')
  : surface === 'settings' ? () => import('./views/settings')
  : () => import('./views/app');

installNativeFeel();

async function mount() {
  const { default: View } = await loadView();
  createRoot(document.getElementById('root')!).render(
    <StrictMode><View /></StrictMode>,
  );
}

// The IPC mock only serves `pnpm dev` previews in a plain browser. Loading it
// dynamically keeps it out of the production bundle every window parses.
const isTauri = '__TAURI_INTERNALS__' in globalThis;
const ready = import.meta.env.DEV && !isTauri
  ? import('@/utils/browser-mock').then(() => undefined, () => undefined)
  : Promise.resolve();
void ready.then(mount).catch((error: unknown) => console.error('Failed to mount Lyra surface', error));
