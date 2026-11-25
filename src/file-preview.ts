import { filePreviewLimits, filePreviewType } from "./file-preview-types";
import { backendInvoke } from "./backend";
import { t } from "./state/i18n";

import type { FilePreviewRequest } from "./state/file-preview";

type RawFilePreview = ArrayBuffer | { content: string; size: number };

function decodeBase64Bytes(content: string, expectedSize: number) {
    const binary = atob(content);
    if (binary.length !== expectedSize) throw new Error(t("drift.preview.error"));

    const bytes = new Uint8Array(binary.length);
    for (let index = 0; index < binary.length; index++) bytes[index] = binary.charCodeAt(index);
    return bytes;
}

function decodePreviewBytes(result: RawFilePreview, limit: number) {
    if (result instanceof ArrayBuffer) {
        if (result.byteLength > limit) throw new Error(t("drift.preview.tooLarge"));
        return new Uint8Array(result);
    }

    if (!result || !Number.isSafeInteger(result.size) || result.size < 0 || typeof result.content !== "string")
        throw new Error(t("drift.preview.error"));
    if (result.size > limit || result.content.length > Math.ceil(limit / 3) * 4)
        throw new Error(t("drift.preview.tooLarge"));
    return decodeBase64Bytes(result.content, result.size);
}

export async function readFilePreview(request: FilePreviewRequest) {
    const kind = filePreviewType(request.path);
    if (!kind) throw new Error(t("drift.preview.unsupported"));
    const invoke = backendInvoke();
    if (!invoke) throw new Error(t("drift.preview.unavailable"));
    const limit = filePreviewLimits[kind];
    const result = await invoke<RawFilePreview>("read_file_preview", {
        path: request.path,
        directory: request.directory,
        maxBytes: limit,
    });
    const bytes = decodePreviewBytes(result, limit);
    const text =
        kind === "markdown" || kind === "text" || kind === "table"
            ? new TextDecoder("utf-8", { fatal: true }).decode(bytes)
            : undefined;
    if (text?.includes("\0")) throw new Error(t("drift.preview.unsupported"));
    return { kind, bytes, text };
}

export function previewParentDirectory(path: string) {
    const normalized = path.replaceAll("\\", "/");
    const split = normalized.lastIndexOf("/");
    if (split <= 0) return "/";

    const parent = normalized.slice(0, split + 1);
    return /^[a-z]:\/$/i.test(parent) ? parent : normalized.slice(0, split);
}

// Limit rendered cells and stop parsing once the visible row window is full.
export function previewTable(text: string, delimiter: string, rowLimit = 200, columnLimit = 50) {
    const rows: string[][] = [];
    let row: string[] = [];
    let field = "";
    let quoted = false;
    let truncated = false;
    const cell = () => {
        if (row.length < columnLimit) row.push(field);
        else truncated = true;
        field = "";
    };
    for (let index = 0; index < text.length; index++) {
        const character = text[index];
        if (character === '"') {
            if (quoted && text[index + 1] === '"') {
                field += '"';
                index++;
            } else quoted = !quoted;
        } else if (!quoted && character === delimiter) cell();
        else if (isRowBreak(character, quoted)) {
            if (character === "\r" && text[index + 1] === "\n") index++;
            cell();
            rows.push(row);
            row = [];
            if (rows.length >= rowLimit) return tableWindow(rows, truncated, index, text.length);
        } else field += character;
    }
    if (field || row.length) {
        cell();
        rows.push(row);
    }
    return { rows, truncated };
}

function isRowBreak(character: string, quoted: boolean) {
    return !quoted && (character === "\n" || character === "\r");
}

function tableWindow(rows: string[][], truncated: boolean, index: number, length: number) {
    return { rows, truncated: truncated || index + 1 < length };
}
