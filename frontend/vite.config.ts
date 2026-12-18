import { defineConfig } from 'vite'
import solidPlugin from 'vite-plugin-solid'

export default defineConfig({
  plugins: [solidPlugin()],
  server: {
    proxy: {
      '/api': 'http://localhost:8000',
      '/v1': { target: 'http://localhost:8000', ws: true },
    },
  },
  build: { outDir: 'dist', target: 'es2022' },
})
