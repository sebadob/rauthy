// Built-UI contract test for the provider links in the account dashboard. All requests are
// intercepted; no backend needs to run.
import assert from 'node:assert/strict';
import { after, before, test } from 'node:test';
import { expect } from '@playwright/test';
import {
    injectTemplates,
    launchChromium,
    ORIGIN,
    readBuiltHtml,
    serveUi,
} from './helpers/browser.mjs';

const ACCOUNT_PATH = '/auth/v1/account';
const USER_ID = 'federated-user';

const USER = {
    id: USER_ID,
    email: 'federated@localhost',
    language: 'en',
    roles: [],
    groups: [],
    enabled: true,
    email_verified: true,
    created_at: 1700000000,
    account_type: 'federated',
    federations: [
        { auth_provider_id: 'p1', federation_uid: 'uid-1', created_at: 1700000000 },
        { auth_provider_id: 'p2', federation_uid: 'uid-2', created_at: 1700000001 },
    ],
    user_values: {},
};

const PROVIDERS = ['p1', 'p2', 'p3'].map(id => ({
    id,
    name: `Provider ${id}`,
    updated: 0,
    hide_login: false,
}));

/** @type {any} */
let browser;
/** @type {string} */
let html;

before(async () => {
    browser = await launchChromium();
    html = injectTemplates(await readBuiltHtml('account.html'), {
        tpl_auth_providers: JSON.stringify(PROVIDERS),
    });
});
after(async () => browser?.close());

test('account: shows each link, removes a single one and offers the other providers', async t => {
    const context = await browser.newContext({ serviceWorkers: 'block' });
    t.after(() => context.close());
    /** @type {string[]} */
    const requests = [];
    await serveUi({
        context,
        documentPath: ACCOUNT_PATH,
        html,
        requests,
        handle: (/** @type {any} */ _route, /** @type {any} */ request, /** @type {URL} */ url) => {
            if (url.pathname === '/auth/v1/oidc/sessioninfo') {
                return {
                    json: {
                        id: 'session-id',
                        csrf_token: 'csrf-token',
                        user_id: USER_ID,
                        roles: '',
                        groups: '',
                        exp: '1700003600',
                        timeout: 'session_long',
                        state: 'Auth',
                    },
                };
            }
            if (url.pathname === `/auth/v1/users/${USER_ID}`) return { json: USER };
            if (request.method() !== 'DELETE') return;
            if (url.pathname === '/auth/v1/providers/p1/link') {
                return { json: { ...USER, federations: USER.federations.slice(1) } };
            }
            // the last one cannot be removed without a password or passkey
            if (url.pathname === '/auth/v1/providers/p2/link') {
                return { status: 400, json: { error: 'BadRequest', message: 'last link' } };
            }
        },
    });

    const page = await context.newPage();
    await page.goto(`${ORIGIN}${ACCOUNT_PATH}`);
    await expect(page.getByText('Provider p1', { exact: true })).toBeVisible();
    await expect(page.getByText('Provider p2', { exact: true })).toBeVisible();

    await page.getByRole('button', { name: 'Unlink Federation: Provider p1' }).click();
    await expect(page.getByText('Provider p1', { exact: true })).toBeHidden();
    await page.getByRole('button', { name: 'Unlink Federation: Provider p2' }).click();
    await expect(page.getByRole('alert')).toContainText('at least a password or a passkey');
    await expect(page.getByText('Provider p2', { exact: true })).toBeVisible();
    assert.deepEqual(
        requests.filter(r => r.startsWith('DELETE')),
        ['DELETE /auth/v1/providers/p1/link', 'DELETE /auth/v1/providers/p2/link'],
    );

    await page.getByRole('button', { name: 'Federate Account', exact: true }).click();
    const dialog = page.getByRole('dialog');
    await expect(dialog.getByRole('button', { name: /Provider p[13]$/ })).toHaveCount(2);
    await expect(dialog.getByRole('button', { name: /Provider p2$/ })).toHaveCount(0);
});
