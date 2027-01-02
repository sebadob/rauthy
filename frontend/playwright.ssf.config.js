// Playwright config for the SSF lifecycle tests.
// Set E2E_BASE_URL when the backend serves the UI on a different port.
import { defineConfig, devices } from '@playwright/test';

const baseURL = process.env.E2E_BASE_URL || 'http://localhost:5173';

export default defineConfig({
    testDir: './tests/e2e',
    testMatch: /ssf\.spec\.mjs$/,
    outputDir: './test-results/ssf',
    fullyParallel: false,
    workers: 1,
    retries: 0,
    timeout: 60_000,
    use: {
        baseURL,
        locale: 'en-US',
        timezoneId: 'Europe/Berlin',
        trace: 'retain-on-failure',
        screenshot: 'only-on-failure',
        serviceWorkers: 'block',
    },
    projects: [
        {
            name: 'setup',
            testMatch: /global\.setup\.mjs$/,
            use: { baseURL },
        },
        {
            name: 'desktop',
            dependencies: ['setup'],
            use: {
                ...devices['Desktop Chrome'],
                viewport: { width: 1440, height: 900 },
                storageState: './test-results/.auth/admin.json',
            },
        },
    ],
});
