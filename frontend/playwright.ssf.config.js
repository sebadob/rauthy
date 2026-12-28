// Playwright config for testing against the Vite dev server (port 5173).
// The Vite dev server proxies /auth/v1/* API calls to the backend on port 8080.
import { defineConfig, devices } from '@playwright/test';

export default defineConfig({
    testDir: './tests/e2e',
    testMatch: /ssf-diagnostic\.spec\.mjs$/,
    outputDir: './test-results/ssf',
    fullyParallel: false,
    workers: 1,
    retries: 0,
    timeout: 60_000,
    use: {
        baseURL: 'http://localhost:5173',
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
            use: { baseURL: 'http://localhost:5173' },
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
