// End-to-end coverage for the single SSF stream in the client Integrations tab.
import { test, expect } from './fixtures.mjs';
import { api } from './helpers/api.mjs';
import { unique } from './helpers/env.mjs';
import {
    createClient,
    deleteClientQuietly,
    expectTabSelected,
    saveAndWait,
    saveButton,
    tab,
    toUpdate,
} from './helpers/clients.mjs';

const CLIENTS = '/auth/v1/admin/clients';
const detailUrl = (/** @type {string} */ id) => `${CLIENTS}?cid=${encodeURIComponent(id)}`;

/**
 * Opens a client and waits for its detail view.
 * @param {import('@playwright/test').Page} page
 * @param {string} id
 */
async function openClient(page, id) {
    await page.goto(detailUrl(id));
    await expect(page.getByRole('textbox', { name: 'Client Name', exact: true })).toBeVisible();
    await expect(page.locator('.admin-entity-header').getByText(id, { exact: true })).toBeVisible();
}

/** Opens the Integrations tab and waits for its selected state. */
async function openIntegrations(/** @type {import('@playwright/test').Page} */ page) {
    await tab(page, 'Integrations').click();
    await expectTabSelected(tab(page, 'Integrations'));
}

/** Saves the visible client form and waits for the update response. */
async function save(/** @type {import('@playwright/test').Page} */ page, /** @type {string} */ id) {
    await saveAndWait(page, saveButton(page), 'PUT', `/clients/${id}`);
    await expect(page.getByText('Invalid Input')).toHaveCount(0);
}

test.describe('SSF client configuration', () => {
    /** @type {string} */
    let id;

    test.beforeEach(async ({ page }) => {
        id = '';
        const config = await api(page, 'POST', 'dev/ssf_config', {});
        test.skip(!config.enable, 'SSF is disabled in the global configuration');
        id = unique('e2e-ssf');
        await page.goto(CLIENTS);
        await createClient(page, id);
    });

    test.afterEach(async ({ page }) => {
        if (id) await deleteClientQuietly(page, id);
    });

    test('enables, saves, reads back, updates and disables one stream', async ({ page }) => {
        await openClient(page, id);
        await openIntegrations(page);
        const main = page.getByRole('main');
        const enable = main.getByRole('checkbox', { name: 'Enable SSF', exact: true });
        const pushUri = main.getByLabel('Push URI', { exact: true });
        const credentials = main.getByLabel('Credentials', { exact: true });
        const pushMode = main.getByRole('checkbox', { name: 'Push mode', exact: true });

        await expect(enable).not.toBeChecked();
        await enable.check();
        await expect(pushUri).toBeVisible();
        await pushUri.fill('https://push.example.com/initial');
        await credentials.fill('initial-test-credentials');
        await pushMode.setChecked(false);
        await save(page, id);

        let stored = await api(page, 'GET', `clients/${id}`);
        expect(stored.ssf).toMatchObject({
            push_uri: 'https://push.example.com/initial',
            credentials: 'initial-test-credentials',
            is_push: false,
        });

        await page.reload();
        await openClient(page, id);
        await openIntegrations(page);
        await expect(enable).toBeChecked();
        await expect(pushUri).toHaveValue('https://push.example.com/initial');
        await expect(credentials).toHaveValue('initial-test-credentials');
        await expect(pushMode).not.toBeChecked();

        await pushUri.fill('https://push.example.com/updated');
        await credentials.fill('updated-test-credentials');
        await pushMode.setChecked(true);
        await save(page, id);
        stored = await api(page, 'GET', `clients/${id}`);
        expect(stored.ssf).toMatchObject({
            push_uri: 'https://push.example.com/updated',
            credentials: 'updated-test-credentials',
            is_push: true,
        });

        await enable.uncheck();
        await expect(pushUri).toHaveCount(0);
        await save(page, id);
        stored = await api(page, 'GET', `clients/${id}`);
        expect(stored.ssf ?? null).toBeNull();

        await page.reload();
        await openClient(page, id);
        await openIntegrations(page);
        await expect(enable).not.toBeChecked();
        await expect(pushUri).toHaveCount(0);
    });

    test('unrelated client updates preserve the stream', async ({ page }) => {
        const before = await api(page, 'GET', `clients/${id}`);
        const configured = await api(page, 'PUT', `clients/${id}`, {
            ...toUpdate(before),
            ssf: {
                push_uri: 'https://push.example.com/preserved',
                credentials: 'preserved-test-credentials',
                is_push: false,
            },
        });
        expect(configured.ssf).toMatchObject({
            push_uri: 'https://push.example.com/preserved',
            is_push: false,
        });

        const renamed = await api(page, 'PUT', `clients/${id}`, {
            ...toUpdate(configured),
            name: 'SSF preservation renamed',
        });
        expect(renamed.ssf).toEqual(configured.ssf);
        const readBack = await api(page, 'GET', `clients/${id}`);
        expect(readBack.ssf).toEqual(configured.ssf);
        expect(readBack.name).toBe('SSF preservation renamed');
    });
});
