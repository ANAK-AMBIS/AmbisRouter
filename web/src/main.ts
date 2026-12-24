import './app.css';
import App from './App.svelte';
import { startTheme } from './lib/theme';
import { mount } from 'svelte';

startTheme();
mount(App, { target: document.getElementById('app')! });
