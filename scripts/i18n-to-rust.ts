// Converts the frontend UI translation modules into the Rust language files and the EN JSON
// fixtures that the i18n tests compare against. Run with `just i18n-convert`, then refresh the
// generated bundles and TS interfaces with `just i18n-prep`.
//
// The Rust structs in src/i18n/src/common.rs and admin.rs are the schema source of truth. Every
// field must exist in every locale module, and the structs may not contain any `Option` fields.
// A newline followed by whitespace or a tab is a template-literal wrap artifact and gets joined
// with a single space. Intentional newlines are never followed by whitespace.
// Formatting belongs to `cargo +nightly fmt`, this script only emits valid Rust.

import { readFileSync, writeFileSync } from "node:fs";
import { registerHooks } from "node:module";
import { resolve as tsExtensionsResolve } from "./ts-extensions-hook.ts";

registerHooks({ resolve: tsExtensionsResolve });

const COMMON_LANGS = [
    "cs",
    "de",
    "en",
    "es",
    "fr",
    "it",
    "ja",
    "ko",
    "nb",
    "nl",
    "pl",
    "pt",
    "ru",
    "uk",
    "zh",
];
const ADMIN_LANGS = COMMON_LANGS.filter((lang) => lang !== "pl");

type Kind = "cow" | "str" | "struct" | "vec";

interface Field {
    name: string;
    struct: undefined | string;
    tsKey: string;
    kind: Kind;
}

type Schema = Map<string, Field[]>;

function snakeToCamel(field: string): string {
    const parts = field.split("_");
    return (
        parts[0] +
        parts
            .slice(1)
            .map((part) => part.charAt(0).toUpperCase() + part.slice(1))
            .join("")
    );
}

function parseStructs(file: string, options: string[]): Schema {
    const source = readFileSync(file, "utf8");
    const schemas: Schema = new Map();
    let fields: undefined | Field[];
    let rename: undefined | string;
    let currentStruct = "";

    for (const rawLine of source.split("\n")) {
        const line = rawLine.trim();
        const structStart = /^pub struct (\w+)<'a> \{$/.exec(line);
        if (structStart) {
            fields = [];
            rename = undefined;
            currentStruct = structStart[1];
            schemas.set(currentStruct, fields);
            continue;
        }
        if (fields === undefined) {
            continue;
        }
        if (line === "}") {
            fields = undefined;
            continue;
        }
        if (line.startsWith("#[serde(")) {
            const renamed = /rename\s*=\s*"([^"]+)"/.exec(line);
            if (renamed) {
                rename = renamed[1];
            }
            continue;
        }
        if (line.startsWith("//")) {
            continue;
        }
        const field = /^pub\s+(r#)?(\w+)\s*:\s*(.+),$/.exec(line);
        if (!field) {
            continue;
        }
        const name = `${field[1] ?? ""}${field[2]}`;
        const type = field[3].trim();
        let kind: Kind;
        let nested = undefined;
        if (type.startsWith("Option<")) {
            options.push(`${currentStruct}.${name}`);
            kind = "str";
        } else if (type === "&'a str") {
            kind = "str";
        } else if (type === "Cow<'a, str>") {
            kind = "cow";
        } else if (type === "Vec<&'a str>") {
            kind = "vec";
        } else {
            kind = "struct";
            nested = type.replace(/<'a>$/, "");
        }
        fields.push({ name, struct: nested, tsKey: rename ?? snakeToCamel(field[2]), kind });
        rename = undefined;
    }
    return schemas;
}

async function loadLocale(url: URL): Promise<Record<string, unknown>> {
    const module = await import(url.href);
    for (const value of Object.values(module)) {
        if (value && typeof value === "object" && !Array.isArray(value)) {
            return value as Record<string, unknown>;
        }
    }
    throw new Error(`no object export found in ${url.pathname}`);
}

// A newline followed by whitespace or a tab can only come from wrapping a template literal in the
// source, so join it into a single space. Real translation breaks never have whitespace after them.
function clean(value: string): string {
    return value.replace(/[ \t]*\n[ \t]+/g, " ").trim();
}

function deepClean(value: unknown): void {
    if (typeof value === "string") {
        return;
    }
    if (Array.isArray(value)) {
        for (const entry of value) {
            deepClean(entry);
        }
        return;
    }
    if (value && typeof value === "object") {
        for (const key of Object.keys(value)) {
            const entry = (value as Record<string, unknown>)[key];
            if (typeof entry === "string") {
                (value as Record<string, unknown>)[key] = clean(entry);
            } else {
                deepClean(entry);
            }
        }
    }
}

function parity(
    schema: Schema,
    root: string,
    obj: Record<string, unknown>,
    path: string,
    missing: string[],
    extra: string[],
): void {
    const fields = schema.get(root);
    if (!fields) {
        throw new Error(`unknown struct ${root}`);
    }
    const consumed = new Set<string>();
    for (const field of fields) {
        const childPath = path === "" ? field.tsKey : `${path}.${field.tsKey}`;
        const value = obj[field.tsKey];
        if (value === undefined) {
            missing.push(childPath);
            continue;
        }
        consumed.add(field.tsKey);
        switch (field.kind) {
            case "struct": {
                if (!value || typeof value !== "object") {
                    extra.push(`${childPath} is not an object`);
                    break;
                }
                parity(
                    schema,
                    field.struct as string,
                    value as Record<string, unknown>,
                    childPath,
                    missing,
                    extra,
                );
                break;
            }
            case "vec": {
                if (!Array.isArray(value)) {
                    missing.push(`${childPath} is not an array`);
                }
                break;
            }
            default: {
                if (typeof value !== "string") {
                    missing.push(`${childPath} is not a string`);
                }
            }
        }
    }
    for (const key of Object.keys(obj)) {
        if (!consumed.has(key)) {
            extra.push(path === "" ? key : `${path}.${key}`);
        }
    }
}

function rustStr(value: string): string {
    let out = "";
    for (const ch of value) {
        if (ch === "\\") {
            out += "\\\\";
        } else if (ch === '"') {
            out += '\\"';
        } else if (ch === "\n") {
            out += "\\n";
        } else if (ch === "\t") {
            out += "\\t";
        } else if (ch < " ") {
            out += `\\u{${(ch.codePointAt(0) as number).toString(16)}}`;
        } else {
            out += ch;
        }
    }
    return `"${out}"`;
}

function emitStruct(
    schema: Schema,
    root: string,
    obj: Record<string, unknown>,
    depth: number,
    prefix = "",
    suffix = "",
): string[] {
    const indent = "    ".repeat(depth);
    const fields = schema.get(root);
    if (!fields) {
        throw new Error(`unknown struct ${root}`);
    }
    const lines = [`${indent}${prefix}${root} {`];
    for (const field of fields) {
        const value = obj[field.tsKey];
        switch (field.kind) {
            case "cow": {
                lines.push(`${indent}    ${field.name}: ${rustStr(value as string)}.into(),`);
                break;
            }
            case "vec": {
                const items = (value as string[]).map(rustStr).join(", ");
                lines.push(`${indent}    ${field.name}: vec![${items}],`);
                break;
            }
            case "struct": {
                lines.push(
                    ...emitStruct(
                        schema,
                        field.struct as string,
                        value as Record<string, unknown>,
                        depth + 1,
                        `${field.name}: `,
                        ",",
                    ),
                );
                break;
            }
            default: {
                lines.push(`${indent}    ${field.name}: ${rustStr(value as string)},`);
            }
        }
    }
    lines.push(`${indent}}${suffix}`);
    return lines;
}
function emitFile(schema: Schema, use: string, root: string, obj: Record<string, unknown>): string {
    const lines = [
        `use crate::${use}::*;`,
        "",
        `pub(crate) fn build() -> ${root}<'static> {`,
        ...emitStruct(schema, root, obj, 1),
        "}",
    ];
    return `${lines.join("\n")}\n`;
}

async function main(): Promise<void> {
    const options: string[] = [];
    const commonSchema = parseStructs("src/i18n/src/common.rs", options);
    const adminSchema = parseStructs("src/i18n/src/admin.rs", options);
    if (options.length > 0) {
        console.error(
            `Option fields must be removed from the structs first:\n${options.join("\n")}`,
        );
        process.exit(1);
    }

    const reports: string[] = [];
    const loaded = new Map<string, Record<string, unknown>>();
    const groups: [string, string[], Schema, string][] = [
        ["common", COMMON_LANGS, commonSchema, "I18nCommon"],
        ["admin", ADMIN_LANGS, adminSchema, "I18nAdmin"],
    ];
    for (const [label, langs, schema, root] of groups) {
        for (const lang of langs) {
            const obj = await loadLocale(
                new URL(`../frontend/src/i18n/${label}/${lang}.ts`, import.meta.url),
            );
            deepClean(obj);
            loaded.set(`${label}:${lang}`, obj);
            const missing: string[] = [];
            const extra: string[] = [];
            parity(schema, root, obj, "", missing, extra);
            for (const entry of missing) {
                reports.push(`${lang} (${label}): missing ${entry}`);
            }
            for (const entry of extra) {
                reports.push(`${lang} (${label}): unexpected ${entry}`);
            }
        }
    }
    if (reports.length > 0) {
        console.error(reports.join("\n"));
        process.exit(1);
    }

    for (const lang of COMMON_LANGS) {
        const obj = loaded.get(`common:${lang}`) as Record<string, unknown>;
        writeFileSync(
            `src/i18n/src/languages/${lang}/common.rs`,
            emitFile(commonSchema, "common", "I18nCommon", obj),
        );
    }
    for (const lang of ADMIN_LANGS) {
        const obj = loaded.get(`admin:${lang}`) as Record<string, unknown>;
        writeFileSync(
            `src/i18n/src/languages/${lang}/admin.rs`,
            emitFile(adminSchema, "admin", "I18nAdmin", obj),
        );
    }
    writeFileSync(
        "src/i18n/src/en_common.json",
        `${JSON.stringify(loaded.get("common:en"), null, 4)}\n`,
    );
    writeFileSync(
        "src/i18n/src/en_admin.json",
        `${JSON.stringify(loaded.get("admin:en"), null, 4)}\n`,
    );
    console.log(
        `emitted ${COMMON_LANGS.length} common and ${ADMIN_LANGS.length} admin language files plus the EN fixtures`,
    );
}

main();
