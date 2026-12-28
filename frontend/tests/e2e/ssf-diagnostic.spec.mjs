// Diagnostic test for the clients admin SSF section.
// Run with: npx playwright test --config playwright.e2e.config.js tests/e2e/ssf-diagnostic.spec.mjs
import { test, expect } from './fixtures.mjs';

const CLIENTS = '/auth/v1/admin/clients';
/** @param {string} id */
const detailUrl = (id) => `${CLIENTS}?cid=${encodeURIComponent(id)}`;

test.describe('SSF diagnostic', () => {
    test('no infinite fetch loop on tab switch', async ({ page }) => {
        /** @type {string[]} */
        const requests = [];
        page.on('request', (req) => {
            if (req.url().includes('/auth/v1/clients')) {
                requests.push(`${req.method()} ${req.url()}`);
            }
        });

        // Open a client
        await page.goto(detailUrl('init_client'));
        await expect(
            page.getByRole('textbox', { name: 'Client Name', exact: true }),
        ).toBeVisible();

        // Wait for initial load to settle
        await page.waitForTimeout(2000);
        const initialCount = requests.length;

        // Switch to Integrations tab
        await page.getByRole('tab', { name: 'Integrations' }).click();
        await page.waitForTimeout(2000);

        const afterTabSwitch = requests.length - initialCount;
        console.log('Requests after tab switch:', afterTabSwitch);
        console.log('Requests:', requests);

        // Should be at most 1-2 requests (client details + maybe SSF)
        expect(afterTabSwitch).toBeLessThan(5);
    });

    test('unsaved dialog does not fire on tab switch', async ({ page }) => {
        await page.goto(detailUrl('init_client'));
        await expect(
            page.getByRole('textbox', { name: 'Client Name', exact: true }),
        ).toBeVisible();

        // Switch tabs
        await page.getByRole('tab', { name: 'Integrations' }).click();
        await page.waitForTimeout(1000);
        await page.getByRole('tab', { name: 'General' }).click();
        await page.waitForTimeout(1000);

        // The unsaved changes dialog should NOT be visible
        const dialog = page.getByRole('dialog');
        await expect(dialog).not.toBeVisible();
    });
});
