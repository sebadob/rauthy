// Sign in with Apple against the dev-only fake Apple of the backend, in a real browser.
//
// Apple answers with a `form_post`: the browser posts the authorization response from Apple's
// site to Rauthy. To get a genuine cross-site request here as well, Rauthy is opened on
// `localhost` and the fake Apple on `127.0.0.1`. Both are the same backend, but for a browser
// they are two different sites: the POST carries no Rauthy cookie, exactly like with Apple.
//
// The fake Apple only exists in a debug build with `dev_mode`, which is what these tests run
// against. `E2E_BACKEND_SELF_URL` must be the URL of the backend as the backend reaches itself,
// and it must be the same as `E2E_BASE_URL`.
import { readFileSync } from 'node:fs';
import { test, expect } from './fixtures.mjs';
import { api } from './helpers/api.mjs';
import { unique } from './helpers/env.mjs';
import { deleteQuietly } from './helpers/entities.mjs';
import {
    NO_SESSION,
    createTestUser,
    deleteTestUser,
    findUserByEmail,
    loginToAccount,
    openAdminPage,
} from './helpers/account.mjs';

const SELF = process.env.E2E_BACKEND_SELF_URL || 'http://localhost:8080';
// the same backend, but another site for the browser
const OTHER_SITE = SELF.replace('//localhost', '//127.0.0.1');
const MOCK = `${SELF}/auth/v1/dev/apple`;

// The credentials the fake Apple accepts, and its test key. The tests run from `frontend/`.
const TEAM_ID = 'MOCKTEAM01';
const KEY_ID = 'MOCKKEY001';
const APPLE_KEY = readFileSync('../src/api/src/dev_only/apple_mock_key.p8', 'utf8');

const FIRST_CONSENT = 'First consent: name and email';
const RETURNING = 'Returning user: email, no name';
const NO_EMAIL = 'Account without an email';
const RELAY = 'Hide My Email';
const CANCEL = 'Cancel';

// Requests that fail by design on the pages of these tests: the two probes of the account
// dashboard (no PAM account, an admin-only question), and the logo of a provider that has none.
const EXPECTED_ERRORS = [
    '404 GET \\/auth\\/v1\\/pam\\/users\\/self',
    '406 GET \\/auth\\/v1\\/users\\/[^/]+\\/self\\/delete',
    '404 GET \\/auth\\/v1\\/providers\\/[^/]+\\/img',
];

/**
 * The allowed errors as the single regex `test.use()` needs: it reads a 2-element array as
 * `[value, fixtureOptions]`.
 * @param {string[]} [more] further `status method path` patterns a test expects
 */
function allowed(more = []) {
    return [new RegExp(`^http (${[...EXPECTED_ERRORS, ...more].join('|')})$`)];
}

test.use({ storageState: NO_SESSION, allowErrors: allowed() });

/** @type {{ page: import('@playwright/test').Page, close: () => Promise<void> }} */
let admin;
/** Ids of everything a test created, removed again afterwards. */
/** @type {{ providers: string[], users: string[] }} */
let created;

test.beforeEach(async ({ browser, baseURL }) => {
    admin = await openAdminPage(browser, /** @type {string} */ (baseURL));
    created = { providers: [], users: [] };
});

test.afterEach(async () => {
    for (const id of created.users) await deleteTestUser(admin.page, id);
    for (const id of created.providers) await deleteQuietly(admin.page, `providers/${id}`);
    await admin.close();
});

/**
 * Creates an Apple provider that points at the fake Apple, which reports the given user.
 * @param {{ sub: string, email: string, changes?: Record<string, any> }} opts
 */
async function createAppleProvider({ sub, email, changes = {} }) {
    const query = new URLSearchParams({ sub, email }).toString();
    const provider = await api(admin.page, 'POST', 'providers/create', {
        name: unique('E2E Apple'),
        typ: 'apple',
        enabled: true,
        issuer: MOCK,
        authorization_endpoint: `${OTHER_SITE}/auth/v1/dev/apple/authorize?${query}`,
        token_endpoint: `${MOCK}/token`,
        use_pkce: false,
        client_secret_basic: false,
        client_secret_post: true,
        auto_onboarding: true,
        auto_link: false,
        hide_login: false,
        client_id: `com.example.${unique('e2e').toLowerCase()}`,
        scope: 'name email',
        apple: { team_id: TEAM_ID, key_id: KEY_ID, private_key: APPLE_KEY },
        ...changes,
    });
    created.providers.push(provider.id);
    return provider;
}

/** A user of the fake Apple that no other test uses. */
function appleUser() {
    const id = unique('e2e-apple').toLowerCase();
    return { sub: `001999.${id}`, email: `${id}@localhost.test` };
}

/**
 * Records the headers of the two requests that carry an Apple login: the cross-site `form_post`
 * and the JSON callback of the callback page.
 * @param {import('@playwright/test').Page} page
 */
function recordLoginRequests(page) {
    /** @type {{ formPost: Record<string, string>[], callback: Record<string, string>[] }} */
    const seen = { formPost: [], callback: [] };
    page.on('request', async req => {
        if (req.method() !== 'POST') return;
        const path = new URL(req.url()).pathname;
        if (path === '/auth/v1/providers/form_post') {
            seen.formPost.push(await req.allHeaders());
        } else if (path === '/auth/v1/providers/callback') {
            seen.callback.push(await req.allHeaders());
        }
    });
    return seen;
}

/**
 * Starts the login at the provider from the login page and answers at the fake Apple.
 * @param {import('@playwright/test').Page} page
 * @param {string} providerName
 * @param {string} answer the label of a button of the fake Apple
 */
async function loginWithApple(page, providerName, answer) {
    await page.goto('/auth/v1/account');
    await expect(page).toHaveURL(/\/auth\/v1\/oidc\/authorize\?client_id=rauthy/);
    await page.getByRole('button', { name: `Login: ${providerName}`, exact: true }).click();

    // the fake Apple lives on the other site
    await expect(page).toHaveURL(new RegExp(`^${OTHER_SITE}/auth/v1/dev/apple/authorize`), {
        timeout: 30_000,
    });
    await expect(page.getByRole('heading', { name: 'Fake Apple' })).toBeVisible();
    await page.getByRole('button', { name: answer, exact: true }).click();
}

/** The account dashboard of the logged-in user. */
async function expectAccount(
    /** @type {import('@playwright/test').Page} */ page,
    /** @type {string} */ email,
) {
    await expect(page).toHaveURL(new RegExp(`^${SELF}/auth/v1/account`), { timeout: 30_000 });
    await expect(page.getByText(email, { exact: true }).first()).toBeVisible();
}

/**
 * Looks a user up by its email and returns the full user, or `undefined`. The list of users only
 * carries a few fields, so the user itself is fetched as well.
 */
async function fullUser(/** @type {string} */ email) {
    const found = await findUserByEmail(admin.page, email);
    return found ? await api(admin.page, 'GET', `users/${found.id}`) : undefined;
}

/** Looks the user of a test up and registers it for the cleanup. */
async function userByEmail(/** @type {string} */ email) {
    const user = await fullUser(email);
    if (user && !created.users.includes(user.id)) created.users.push(user.id);
    return user;
}

test.describe('Sign in with Apple', () => {
    test('first login: a cross-site form_post without cookies creates the user with its name', async ({
        page,
    }) => {
        const who = appleUser();
        const provider = await createAppleProvider(who);
        const requests = recordLoginRequests(page);
        await loginWithApple(page, provider.name, FIRST_CONSENT);
        await expectAccount(page, who.email);

        // The browser posted from the other site: no cookie of Rauthy came along, so the receiver
        // could not rely on any session.
        expect(requests.formPost).toHaveLength(1);
        expect(requests.formPost[0]['sec-fetch-site']).toBe('cross-site');
        expect(requests.formPost[0]['cookie']).toBeUndefined();
        // never Rauthy's own origin (the fake Apple inherits the `no-referrer` policy of the
        // backend, which makes the browser send `null` here)
        expect(requests.formPost[0]['origin']).not.toBe(SELF);
        // The callback page finished the login from Rauthy's own site, with the session and the
        // callback cookie.
        expect(requests.callback).toHaveLength(1);
        expect(requests.callback[0]['sec-fetch-site']).toBe('same-origin');
        expect(requests.callback[0]['cookie']).toContain('UpstreamAuthCallback=');
        // neither the authorization code nor the name ever was part of a URL
        expect(page.url()).not.toContain('code=');

        // the name of the first consent survived the redirect
        const user = await userByEmail(who.email);
        expect(user).toMatchObject({
            email: who.email,
            given_name: 'Mock',
            family_name: 'User',
            email_verified: true,
            auth_provider_id: provider.id,
        });
    });

    test('the callback page shows that the login is being finished', async ({ page }) => {
        const who = appleUser();
        const provider = await createAppleProvider(who);
        // Apple's token endpoint takes about a second. The callback is held back a little, so the
        // waiting state can be seen. This is a test of its own: request interception hides the
        // `Sec-Fetch-*` headers the cross-site test above asserts.
        await page.route('**/auth/v1/providers/callback', async route => {
            if (route.request().method() !== 'POST') return route.continue();
            await new Promise(resolve => setTimeout(resolve, 1500));
            await route.continue();
        });

        await loginWithApple(page, provider.name, FIRST_CONSENT);
        await expect(page.getByRole('status').filter({ hasText: 'Signing you in…' })).toBeVisible();
        await expectAccount(page, who.email);
        await userByEmail(who.email);
    });

    test('repeat logins keep the name and the email', async ({ page, browser, baseURL }) => {
        const who = appleUser();
        const provider = await createAppleProvider(who);

        await loginWithApple(page, provider.name, FIRST_CONSENT);
        await expectAccount(page, who.email);
        const first = await userByEmail(who.email);
        expect(first).toMatchObject({ given_name: 'Mock', family_name: 'User' });

        // each answer of the fake Apple in a browser of its own, like a new device
        for (const answer of [RETURNING, RELAY, NO_EMAIL]) {
            const ctx = await browser.newContext({ baseURL, storageState: NO_SESSION });
            try {
                const again = await ctx.newPage();
                await loginWithApple(again, provider.name, answer);
                await expectAccount(again, who.email);
            } finally {
                await ctx.close();
            }
            expect(await userByEmail(who.email), answer).toMatchObject({
                id: first.id,
                email: who.email,
                given_name: 'Mock',
                family_name: 'User',
                email_verified: true,
            });
        }
    });

    test.describe('rejected logins', () => {
        // An account without an email cannot be onboarded: the callback answers with a 400.
        test.use({ allowErrors: allowed(['400 POST \\/auth\\/v1\\/providers\\/callback']) });

        test('an unknown account without an email is not onboarded', async ({ page }) => {
            const who = appleUser();
            const provider = await createAppleProvider(who);

            await loginWithApple(page, provider.name, NO_EMAIL);
            await expect(page).toHaveURL(new RegExp(`^${SELF}/auth/v1/providers/callback`));
            await expect(page.getByText(/No `email` in ID token claims/)).toBeVisible();
            expect(await userByEmail(who.email)).toBeUndefined();
        });
    });

    test('cancel shows the error and logs nobody in', async ({ page }) => {
        const who = appleUser();
        const provider = await createAppleProvider(who);
        const requests = recordLoginRequests(page);

        await loginWithApple(page, provider.name, CANCEL);
        await expect(page).toHaveURL(
            new RegExp(`^${SELF}/auth/v1/providers/callback\\?error=user_cancelled_authorize$`),
        );
        await expect(page.getByText('user_cancelled_authorize')).toBeVisible();
        // a description that Apple does not send must not show up as text
        await expect(page.getByText('undefined')).toHaveCount(0);
        // nothing was handed to the callback
        expect(requests.callback).toHaveLength(0);
        expect(await userByEmail(who.email)).toBeUndefined();
    });

    test('an idp_hint goes straight to Apple', async ({ page }) => {
        const who = appleUser();
        const provider = await createAppleProvider(who);

        await page.goto('/auth/v1/account');
        await expect(page).toHaveURL(/\/auth\/v1\/oidc\/authorize\?client_id=rauthy/);
        await page.goto(`${page.url()}&idp_hint=${provider.id}`);

        await expect(page).toHaveURL(new RegExp(`^${OTHER_SITE}/auth/v1/dev/apple/authorize`), {
            timeout: 30_000,
        });
        const url = new URL(page.url());
        expect(url.searchParams.get('response_mode')).toBe('form_post');
        expect(url.searchParams.get('scope')).toBe('name email');
        expect(url.searchParams.get('nonce')).toBeTruthy();
        expect(url.searchParams.get('redirect_uri')).toBe(`${SELF}/auth/v1/providers/form_post`);

        await page.getByRole('button', { name: FIRST_CONSENT, exact: true }).click();
        await expectAccount(page, who.email);
        await userByEmail(who.email);
    });
});

test.describe('linking an account to Apple', () => {
    test('links when Apple shares the email of the account', async ({ page }) => {
        const user = await createTestUser(admin.page, { prefix: 'e2e-apple-link' });
        created.users.push(user.id);
        const provider = await createAppleProvider({
            sub: appleUser().sub,
            email: user.email,
        });

        await loginToAccount(page, user);
        await page.getByRole('button', { name: 'Federate Account', exact: true }).click();
        await page
            .getByRole('button', { name: `Federate Account: ${provider.name}`, exact: true })
            .click();
        await expect(page).toHaveURL(new RegExp(`^${OTHER_SITE}/auth/v1/dev/apple/authorize`), {
            timeout: 30_000,
        });
        await page.getByRole('button', { name: RETURNING, exact: true }).click();
        await expectAccount(page, user.email);

        expect(await fullUser(user.email)).toMatchObject({
            id: user.id,
            auth_provider_id: provider.id,
        });
    });

    test.describe('with a private relay address', () => {
        // The address Apple shares is not the one of the account: the link is refused.
        test.use({ allowErrors: allowed(['400 POST \\/auth\\/v1\\/providers\\/callback']) });

        test('is refused and creates no second account', async ({ page }) => {
            const user = await createTestUser(admin.page, { prefix: 'e2e-apple-relay' });
            created.users.push(user.id);
            const relay = `${unique('relay').toLowerCase()}@privaterelay.appleid.com`;
            const provider = await createAppleProvider({ sub: appleUser().sub, email: relay });

            await loginToAccount(page, user);
            await page.getByRole('button', { name: 'Federate Account', exact: true }).click();
            await page
                .getByRole('button', { name: `Federate Account: ${provider.name}`, exact: true })
                .click();
            await expect(page).toHaveURL(new RegExp(`^${OTHER_SITE}/auth/v1/dev/apple/authorize`), {
                timeout: 30_000,
            });
            await page.getByRole('button', { name: RELAY, exact: true }).click();
            await expect(page.getByText('Invalid E-Mail')).toBeVisible();

            // the account is untouched, and nobody was onboarded with the relay address
            const after = await fullUser(user.email);
            expect(after.auth_provider_id ?? null).toBeNull();
            expect(await findUserByEmail(admin.page, relay)).toBeUndefined();
        });
    });
});
