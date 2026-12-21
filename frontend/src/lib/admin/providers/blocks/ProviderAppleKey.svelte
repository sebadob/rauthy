<script lang="ts">
    import { useI18nAdmin } from '#state/i18n_admin.svelte.ts';
    import type { AuthProviderType } from '#api/types/auth_provider.ts';

    let {
        pem = $bindable(''),
        stored = false,
        typ,
    }: {
        // The `.p8` key to send. It is never displayed, only its source is.
        pem: string;
        // A key is stored already: without a new one, the stored key is kept.
        stored?: boolean;
        // A file read that finishes after the provider type changed is dropped.
        typ: AuthProviderType;
    } = $props();

    // Upper bound of the backend for a `.p8` key as PEM
    const KEY_MAX_LEN = 1024;
    const PEM_START = '-----BEGIN PRIVATE KEY-----';
    const PEM_END = '-----END PRIVATE KEY-----';

    let ta = useI18nAdmin();

    let source = $state('');
    let err = $state('');
    let pasteOpen = $state(false);
    let pasted = $state('');
    let dragOver = $state(false);
    let refFile: undefined | HTMLInputElement = $state();

    // Reading a file is asynchronous. When the type changes meanwhile, the key belongs to a form
    // that is gone.
    let generation = 0;
    $effect(() => {
        if (typ) {
            generation += 1;
        }
    });
    // Switching to another preset removes this control. A read that finishes after that must not
    // reach the form of the next one through the bound key.
    $effect(() => () => {
        generation += 1;
    });

    // The key is cleared from outside after a save or a type switch: forget where it came from.
    $effect(() => {
        if (!pem) {
            source = '';
        }
    });

    function accept(value: string, from: string): boolean {
        let key = value.trim();
        if (key.length > KEY_MAX_LEN || !key.startsWith(PEM_START) || !key.endsWith(PEM_END)) {
            err = ta.providers.config.appleKeyInvalid;
            return false;
        }
        err = '';
        pem = key;
        source = from;
        return true;
    }

    async function readFile(file: undefined | File) {
        if (!file) {
            return;
        }
        let read = generation;
        // The file is only read here in the browser. It is sent with the form, like a typed key.
        let text = file.size <= KEY_MAX_LEN ? await file.text() : '';
        if (read !== generation || typ !== 'apple') {
            return;
        }
        accept(text, file.name);
    }

    async function onFileChange(ev: Event & { currentTarget: EventTarget & HTMLInputElement }) {
        let input = ev.currentTarget;
        await readFile(input.files?.[0]);
        input.value = '';
    }

    async function onDrop(ev: DragEvent) {
        ev.preventDefault();
        dragOver = false;
        await readFile(ev.dataTransfer?.files?.[0]);
    }

    function onPasteInput() {
        // Only a complete key is taken, then it leaves the screen right away.
        if (pasted.includes(PEM_END) && accept(pasted, ta.providers.config.appleKeyPasted)) {
            pasted = '';
            pasteOpen = false;
        }
    }

    function remove() {
        pem = '';
        source = '';
        err = '';
    }
</script>

<div class="apple-key">
    <div class="label font-label" id="apple-key-label">
        {ta.providers.config.applePrivateKey}
        {#if !stored}
            <span class="required" aria-hidden="true">*</span>
        {/if}
    </div>

    <div
        class="zone"
        class:drag-over={dragOver}
        class:loaded={!!pem}
        role="group"
        aria-labelledby="apple-key-label"
        ondragover={ev => {
            ev.preventDefault();
            dragOver = true;
        }}
        ondragleave={() => (dragOver = false)}
        ondrop={onDrop}
    >
        {#if pem}
            <span class="status" role="status">
                <span class="check" aria-hidden="true">✓</span>
                <span class="source">{source}</span>
                <span class="muted">· {ta.providers.config.appleKeyLoaded}</span>
            </span>
            <button type="button" class="link" onclick={remove}>
                {ta.providers.config.appleKeyRemove}
            </button>
        {:else}
            <button type="button" class="choose" onclick={() => refFile?.click()}>
                {ta.providers.config.applePrivateKeyFile}
            </button>
            <span class="muted">{ta.providers.config.appleKeyDrop}</span>
        {/if}
        <input
            bind:this={refFile}
            class="hidden"
            type="file"
            accept=".p8,.pem,.txt"
            aria-label={ta.providers.config.applePrivateKeyFile}
            tabindex="-1"
            onchange={onFileChange}
        />
    </div>

    {#if err}
        <p class="err" role="alert">{err}</p>
    {/if}

    {#if !pem}
        {#if pasteOpen}
            <textarea
                class="paste font-mono"
                bind:value={pasted}
                oninput={onPasteInput}
                rows="4"
                maxlength={KEY_MAX_LEN}
                autocomplete="off"
                spellcheck="false"
                placeholder={PEM_START}
                aria-label={ta.providers.config.appleKeyPaste}
            ></textarea>
        {:else}
            <button type="button" class="link" onclick={() => (pasteOpen = true)}>
                {ta.providers.config.appleKeyPaste}
            </button>
        {/if}
    {/if}

    <p class="ui-muted-copy">
        {stored && !pem
            ? ta.providers.config.applePrivateKeyKeep
            : ta.providers.config.applePrivateKeyDesc}
    </p>
</div>

<style>
    .apple-key {
        display: grid;
        gap: 0.5rem;
        justify-items: start;
    }

    .label {
        color: var(--ui-text);
    }

    .required {
        color: hsl(var(--error));
    }

    .zone {
        width: 100%;
        min-height: 3.5rem;
        display: flex;
        align-items: center;
        flex-wrap: wrap;
        gap: 0.5rem 1rem;
        padding: 0.75rem 1rem;
        border: 1px dashed var(--ui-outline);
        border-radius: var(--border-radius);
        box-sizing: border-box;
    }

    .zone.drag-over {
        border-color: hsl(var(--action));
        background: var(--ui-hover);
    }

    .zone.loaded {
        border-style: solid;
        justify-content: space-between;
    }

    .status {
        display: flex;
        align-items: center;
        gap: 0.4rem;
        min-width: 0;
    }

    .source {
        overflow-wrap: anywhere;
        font-weight: 600;
    }

    .check {
        color: hsl(var(--action));
    }

    .muted {
        color: var(--ui-muted);
    }

    .choose {
        padding: 0.4rem 0.9rem;
        border: 1px solid hsl(var(--action));
        border-radius: var(--border-radius);
        background: transparent;
        color: hsl(var(--action));
        font: inherit;
        cursor: pointer;
    }

    .choose:hover {
        background: var(--ui-hover);
    }

    .link {
        padding: 0;
        border: none;
        background: none;
        color: hsl(var(--action));
        font: inherit;
        text-decoration: underline;
        cursor: pointer;
    }

    .hidden {
        display: none;
    }

    .paste {
        width: 100%;
        box-sizing: border-box;
        resize: vertical;
    }

    .err {
        margin: 0;
    }

    p {
        margin: 0;
    }
</style>
