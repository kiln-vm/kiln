import { mount } from 'svelte';
import './app.css';
// Applies the light or dark theme before the first page draws.
import './lib/theme.svelte';
import App from './App.svelte';

mount(App, { target: document.getElementById('app')! });
