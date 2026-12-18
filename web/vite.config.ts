import { defineConfig, type ProxyOptions } from 'vite';
import { svelte } from '@sveltejs/vite-plugin-svelte';

// `npm run dev` serves the UI here and passes the API to a running
// kiln-gateway, which checks Host and Origin: both are set to its own.
const gateway = process.env.KILN_GATEWAY ?? 'http://127.0.0.1:8730';
const proxy: ProxyOptions = {
  target: gateway,
  changeOrigin: true,
  ws: true,
  configure(server) {
    server.on('proxyReq', (req) => req.setHeader('origin', gateway));
  },
};

export default defineConfig({
  plugins: [svelte()],
  build: {
    outDir: 'dist',
    // The gateway serves assets/ as immutable: every file there is hashed.
    assetsDir: 'assets',
    target: 'es2022',
  },
  server: {
    host: '127.0.0.1',
    proxy: { '/api': proxy, '/auth': proxy },
  },
  test: {
    include: ['src/**/*.test.ts'],
  },
});
