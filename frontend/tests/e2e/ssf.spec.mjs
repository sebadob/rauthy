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
const POLL_DESC =
    'Poll mode uses a client_credentials access token for this client. Push URI and credentials are cleared and not used.';
const GLOBAL_DISABLED_DESC = 'SSF is disabled in the global configuration.';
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
        id = unique('e2e-ssf');
        await page.goto(CLIENTS);
        await createClient(page, id);
        const client = await api(page, 'GET', `clients/${id}`);
        test.skip(!client.ssf_globally_enabled, 'SSF is disabled in the global configuration');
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
        await expect(main.getByText(POLL_DESC, { exact: true })).toBeVisible();
        await expect(pushUri).toHaveCount(0);
        await expect(credentials).toHaveCount(0);
        await save(page, id);

        let stored = await api(page, 'GET', `clients/${id}`);
        expect(stored.ssf).toMatchObject({
            push_uri: '',
            credentials: '',
            is_push: false,
        });

        await page.reload();
        await openClient(page, id);
        await openIntegrations(page);
        await expect(enable).toBeChecked();
        await expect(pushMode).not.toBeChecked();
        await expect(pushUri).toHaveCount(0);
        await expect(credentials).toHaveCount(0);

        await pushMode.setChecked(true);
        await expect(pushUri).toHaveValue('');
        await expect(credentials).toHaveValue('');
        await pushUri.fill('https://push.example.com/updated');
        await credentials.fill('updated-test-credentials');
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
            push_uri: '',
            credentials: '',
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

    test('disables every SSF control when globally disabled', async ({ page }) => {
        const before = await api(page, 'GET', `clients/${id}`);
        await api(page, 'PUT', `clients/${id}`, {
            ...toUpdate(before),
            ssf: {
                push_uri: 'https://push.example.com/disabled',
                credentials: 'disabled-test-credentials',
                is_push: true,
            },
        });

        const detailPattern = `**/auth/v1/clients/${id}`;
        await page.route(detailPattern, async route => {
            if (route.request().method() !== 'GET') {
                await route.continue();
                return;
            }
            const response = await route.fetch();
            const body = await response.json();
            // Keep the stream in this mocked response so every control is rendered and checked.
            body.ssf_globally_enabled = false;
            await route.fulfill({ response, json: body });
        });

        await openClient(page, id);
        await openIntegrations(page);
        const main = page.getByRole('main');
        await expect(main.getByText(GLOBAL_DISABLED_DESC, { exact: true })).toBeVisible();
        await expect(
            main.getByRole('checkbox', { name: 'Enable SSF', exact: true }),
        ).toBeDisabled();
        await expect(main.getByRole('checkbox', { name: 'Push mode', exact: true })).toBeDisabled();
        await expect(main.getByLabel('Push URI', { exact: true })).toBeDisabled();
        await expect(main.getByLabel('Credentials', { exact: true })).toBeDisabled();
        await expect(main.getByRole('button', { name: 'Show', exact: true })).toBeDisabled();
        await page.unroute(detailPattern);
    });

    test('warns about unsaved SSF edits after the details fetch', async ({ page }) => {
        const before = await api(page, 'GET', `clients/${id}`);
        await api(page, 'PUT', `clients/${id}`, {
            ...toUpdate(before),
            ssf: {
                push_uri: 'https://push.example.com/original',
                credentials: 'original-test-credentials',
                is_push: true,
            },
        });

        const details = page.waitForResponse(
            response =>
                response.request().method() === 'GET' &&
                new URL(response.url()).pathname === `/auth/v1/clients/${id}`,
        );
        await openClient(page, id);
        await details;
        await openIntegrations(page);

        const pushUri = page.getByRole('main').getByLabel('Push URI', { exact: true });
        await expect(pushUri).toHaveValue('https://push.example.com/original');
        await pushUri.fill('https://push.example.com/edited');
        await tab(page, 'General').click();

        const dialog = page.getByRole('dialog', { name: 'Unsaved changes', exact: true });
        await expect(dialog).toBeVisible();
        await expectTabSelected(tab(page, 'Integrations'));
        await dialog.getByRole('button', { name: 'Cancel', exact: true }).click();
        await expect(dialog).not.toBeVisible();

        await save(page, id);
        await pushUri.fill('https://push.example.com/after-save');
        await tab(page, 'General').click();
        await expect(dialog).toBeVisible();
        await expectTabSelected(tab(page, 'Integrations'));
        await dialog.getByRole('button', { name: 'Discard', exact: true }).click();
        await expect(dialog).not.toBeVisible();
        await expectTabSelected(tab(page, 'General'));
    });
});
