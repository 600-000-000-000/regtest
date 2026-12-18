import { defineConfig } from 'vitest/config'

// End-to-end tests against a running stack (see e2e/regtest.e2e.test.ts).
export default defineConfig({
  test: {
    environment: 'node',
    include: ['e2e/**/*.e2e.test.ts'],
    testTimeout: 60_000,
    hookTimeout: 120_000,
    fileParallelism: false,
  },
})
