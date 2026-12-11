import { i18nBundleUrl } from './i18n_bundle.ts';
import type { I18nAdmin } from '../i18n/admin/interface.ts';

// This hack makes typescript happy and is fine as long as
// we `initI18nAdmin()` as the very first thing in +layout, which blocks
// rendering until the bundle arrived.
let _i18n: I18nAdmin = undefined as any as I18nAdmin;

// IMPORTANT:
//
// It is not possible to set a new value to the returned rune without a page reload!
// Such an API is usually a very bad idea because you can easily mess it up.
// However, in this case we want it like that on purpose.
//
// We only ever set the i18n_email in the initial routing or inside the <LangSelector>.
// A manual page reload is only necessary in the <LangSelector> though which is a
// small price when we never need a `get()` in so many other places where we just read
// the value.
//
// For the same reason, we don't even need a rune here.
export function useI18nAdmin(): I18nAdmin {
    return _i18n;
}

export async function initI18nAdmin(): Promise<void> {
    const res = await fetch(i18nBundleUrl('admin'));
    if (!res.ok) {
        throw new Error(`i18n admin bundle request failed with status ${res.status}`);
    }
    _i18n = (await res.json()) as I18nAdmin;
}
