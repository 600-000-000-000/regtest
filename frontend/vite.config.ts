import { defineConfig } from 'vite'
import solidPlugin from 'vite-plugin-solid'

export default defineConfig({
  plugins: [solidPlugin()],
  server: {
    proxy: { '/api': 'http://localhost:8000' },
  },
  build: { outDir: 'dist', target: 'es2022' },
})
