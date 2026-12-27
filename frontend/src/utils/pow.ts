import { fetchPost } from '#api/fetch.ts';

export interface PowSolveResult {
    pow?: string;
    /** Full client-side duration in milliseconds, including worker start and message passing. */
    durMs?: number;
}

export async function fetchSolvePow(): Promise<PowSolveResult> {
    const start = performance.now();
    // spawn the worker in advance so it can async load the wasm already
    let worker = new Worker(new URL('../workers/pow.ts', import.meta.url), { type: 'module' });

    let res = await fetchPost<string>('/auth/v1/pow');
    if (res.text) {
        let challenge = res.text;
        let pow = await new Promise<string>(resolve => {
            worker.onmessage = ev => {
                resolve(ev.data as string);
            };
            worker.postMessage(challenge);
        });
        return { pow, durMs: Math.round(performance.now() - start) };
    } else {
        console.error(res.error);
        return {};
    }
}
