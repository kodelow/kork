import { defineConfig } from 'vite';

export default defineConfig(({ mode }) => ({
  // Serve ../examples at / in dev so ?trace=sdpa_eager.json works;
  // never ship the example traces in a production build.
  publicDir: mode === 'development' ? '../examples' : false,
  build: { target: 'es2022' },
}));
