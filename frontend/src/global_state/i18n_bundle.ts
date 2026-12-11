import { useLang } from './language.svelte.ts';

/**
 * Bundle URL of the browser preload link that the backend baked into `<head>`, so a fetch
 * lands on the already preloaded cache entry including its `h` cache buster. Without such a
 * link we fall back to a plain URL, which loses the cache buster but stays functional.
 */
export function i18nBundleUrl(kind: 'common' | 'admin'): string {
    for (const link of document.querySelectorAll('link[rel="preload"][as="fetch"]')) {
        const href = link.getAttribute('href') ?? '';
        if (href.includes(`/auth/v1/i18n/${kind}/`)) {
            return href;
        }
    }
    return `/auth/v1/i18n/${kind}/${useLang()}`;
}
