import { expect } from '@playwright/test';
import { readFile } from 'node:fs/promises';
import assert from 'node:assert/strict';
import { after, before, test } from 'node:test';
import { fileURLToPath } from 'node:url';
import { injectTemplates, launchChromium, readBuiltHtml, serveUi } from './helpers/browser.mjs';

/** @type {Awaited<ReturnType<typeof launchChromium>>} */
let browser;
let html = '';
let theme = '';
const documentPath = '/auth/v1/';

before(async () => {
    html = await readBuiltHtml('index.html');
    theme = await readFile(new URL('../src/css/theme.css', import.meta.url), 'utf8');
    browser = await launchChromium();
});
after(async () => browser?.close());

for (const showOptionalLinks of [true, false]) {
    test(`public home respects registration and admin visibility (${showOptionalLinks})`, async t => {
        const context = await browser.newContext({ locale: 'en-US' });
        t.after(() => context.close());
        await serveUi({
            context,
            documentPath,
            html: injectTemplates(html, {
                tpl_admin_btn_hide: String(!showOptionalLinks),
                tpl_is_reg_open: String(showOptionalLinks),
            }),
            requests: [],
            handle: (_, request, url) => {
                if (request.method() === 'GET' && url.pathname.startsWith('/auth/v1/theme/')) {
                    return { contentType: 'text/css', body: theme };
                }
            },
        });

        const page = await context.newPage();
        await page.goto(`http://localhost${documentPath}`);
        const navigation = page.getByRole('navigation', { name: 'Rauthy' });
        await expect(page.getByRole('button', { name: /Change Theme/ })).toBeVisible();
        await expect(navigation.getByRole('link', { name: 'Account' })).toHaveAttribute(
            'href',
            '/auth/v1/account',
        );

        if (showOptionalLinks) {
            const admin = navigation.getByRole('link', { name: 'Admin' });
            await expect(admin).toHaveAttribute('href', '/auth/v1/admin');
            await expect(admin).toHaveCSS('border-top-style', 'solid');
            await expect(navigation.locator('[href="/auth/v1/users/register"]')).toBeVisible();
        } else {
            await expect(navigation.getByRole('link')).toHaveCount(1);
        }
    });
}

test('the client logos on the dashboard follow the theme', async t => {
    const context = await browser.newContext({ locale: 'en-US', colorScheme: 'dark' });
    t.after(() => context.close());
    /** @type {string[]} */
    const logoRequests = [];
    const svg = fileURLToPath(new URL('../../assets/logo/rauthy_dark.svg', import.meta.url));
    const client = { client_uri: 'https://client.example.com' };

    await serveUi({
        context,
        documentPath,
        html: injectTemplates(html, { tpl_dashboard_enabled: 'true' }),
        requests: [],
        handle: (_, _request, url) => {
            if (url.pathname === '/auth/v1/dashboard_data') {
                return {
                    json: [
                        { ...client, id: 'both', logo_updated: 42, logo_updated_dark: 43 },
                        { ...client, id: 'light', logo_updated: 44 },
                        { ...client, id: 'dark', logo_updated_dark: 45 },
                        { ...client, id: 'none' },
                    ],
                };
            }
            if (url.pathname.endsWith('/logo')) {
                logoRequests.push(url.pathname.split('/')[4] + url.search);
                return { path: svg };
            }
        },
    });

    const page = await context.newPage();
    await page.goto(`http://localhost${documentPath}`);
    const logo = (/** @type {string} */ id) =>
        page.getByRole('link', { name: id, exact: true }).locator('img');
    await expect(logo('dark')).toHaveJSProperty('complete', true);
    await expect.poll(() => logoRequests.length).toBe(3);
    // the light logo is only requested if there is no dark one
    assert.deepEqual(logoRequests.toSorted(), [
        'both?updated=43&theme=dark',
        'dark?updated=45&theme=dark',
        'light?updated=44',
    ]);

    await page.getByRole('button', { name: 'Change Theme' }).click();
    await expect(logo('both')).toHaveAttribute('src', '/auth/v1/clients/both/logo?updated=42');
    await expect(logo('light')).toHaveAttribute('src', '/auth/v1/clients/light/logo?updated=44');
});
