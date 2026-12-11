// Maps extensionless relative imports to their .ts files so Node can load the locale modules
// directly with type stripping, without a bundler or any dependencies.

import { existsSync } from "node:fs";
import { fileURLToPath } from "node:url";

export function resolve(specifier, context, nextResolve) {
    try {
        return nextResolve(specifier, context);
    } catch (err) {
        if (!specifier.startsWith("./") && !specifier.startsWith("../")) {
            throw err;
        }
        if (!context.parentURL) {
            throw err;
        }
        const target = new URL(`${specifier}.ts`, context.parentURL);
        if (!existsSync(fileURLToPath(target))) {
            throw err;
        }
        return { url: target.href, shortCircuit: true };
    }
}
