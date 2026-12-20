import { defineConfig, type Plugin, type ProxyOptions } from 'vite';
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

// Carbon's CSS loads IBM Plex from IBM's CDN. Kiln makes no outside
// requests and must work offline, and the gateway's CSP allows only its
// own origin: drop those @font-face rules and use Kiln's own font stacks
// (`--font`, `--mono` in app.css) wherever Carbon names Plex.
function carbonWithoutCdnFonts(): Plugin {
  return {
    name: 'carbon-without-cdn-fonts',
    enforce: 'pre',
    transform(code, id) {
      if (!/carbon-components-svelte[\\/]css[\\/].*\.css/.test(id)) return null;
      const out = code
        .replace(/@font-face\s*\{[^}]*\}/g, '')
        .replace(/font-family:\s*['"]?IBM Plex Sans[^;}]*/g, 'font-family:var(--font)')
        .replace(/font-family:\s*['"]?IBM Plex Mono[^;}]*/g, 'font-family:var(--mono)');
      return { code: out, map: null };
    },
  };
}

export default defineConfig({
  plugins: [carbonWithoutCdnFonts(), svelte()],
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
