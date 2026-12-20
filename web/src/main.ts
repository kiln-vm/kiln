import { mount } from 'svelte';
// Carbon's components and themes first, so Kiln's own rules win.
import 'carbon-components-svelte/css/all.css';
import './app.css';
// Applies the light or dark theme before the first page draws.
import './lib/theme.svelte';
import App from './App.svelte';

mount(App, { target: document.getElementById('app')! });
