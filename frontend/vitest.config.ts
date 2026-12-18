import { defineConfig } from 'vitest/config'

// Unit tests cover the pure TS libs (wallet, electrum client, api helpers), so
// no Solid plugin / DOM environment is needed.
export default defineConfig({
  test: {
    environment: 'node',
    include: ['src/**/*.test.ts'],
  },
})
