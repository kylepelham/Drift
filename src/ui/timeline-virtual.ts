import { clarificationAnswer } from "./clarification-answer";
import { messageText } from "../engine/store";
import { largeUserText } from "./message";

import type { MessageEntry } from "../engine/store";
import type { Part } from "../engine/parts";

export const estimatedRow = 96;
const overscan = 800;
// The "at the bottom" distance; scrollGestureSticks and shouldShowScrollToBottom must share it.
const stickyThresholdPx = 80;

export function estimatedTimelineRow(
    entry: MessageEntry,
    fontSize = 13,
    parts: Part[] = entry.parts,
    thinkingOnly = false,
    collapsedSummary = false,
) {
    if (thinkingOnly) return 32;
    if (collapsedSummary) return 44;
    const shown = parts === entry.parts ? entry : { ...entry, parts };
    if (clarificationAnswer(shown)) return 40;

    return estimatedContentRow(entry, shown, parts, fontSize);
}

function estimatedContentRow(entry: MessageEntry, shown: MessageEntry, parts: Part[], fontSize: number) {
    const text = messageText(shown);
    const generated = parts.some((part) => part.type === "nudge");
    if (entry.info.role === "user" && !generated && largeUserText(text))
        return Math.max(estimatedRow, Math.ceil(text.split("\n").length * fontSize * 1.6 + 62));

    const toolCount = parts.filter((part) => part.type === "tool_call").length;
    if (entry.info.role === "assistant" && !text && toolCount > 0) return Math.max(40, toolCount * 36 + 4);

    const width = entry.info.role === "user" ? 72 : 88;
    const textHeight = estimateTextLines(text, width) * 14 * 1.6;
    const chrome = text ? 48 : 0;

    return Math.max(estimatedRow, Math.ceil(textHeight + toolCount * 56 + chrome));
}

export function estimateTextLines(text: string, width: number) {
    let fenced = false;
    return text.split("\n").reduce((total, line) => {
        if (/^\s*```/.test(line)) {
            fenced = !fenced;
            return total + 1;
        }

        if (fenced) return total + 1;
        if (!line) return total;

        return total + Math.max(1, Math.ceil(line.length / width));
    }, 0);
}

/** A row that sat wholly above the viewport before it resized moves everything in view; judged by its old bottom. */
export function resizeCompensation(previous: number, next: number, rowBottom: number, viewportTop: number) {
    return rowBottom - next + previous <= viewportTop ? next - previous : 0;
}

/** What the reader is looking at and where it was, most precise first, so a size change anywhere else can be undone. */
export type ScrollAnchor = { node: Element; top: number; mid?: string }[];

/** The element on the reading line (just under the header) and its row, else the first row crossing the line. */
export function captureAnchor(scroller: HTMLElement, line: number): ScrollAnchor | undefined {
    const box = scroller.getBoundingClientRect();
    const y = box.top + line;
    const { hit, row } = probeAnchor(scroller, box.left + box.width / 2, y);
    let nodes: (Element | undefined)[];
    if (row && hit) nodes = hit === row ? [row] : [hit, row];
    else nodes = [firstRowAt(scroller, y)];
    const anchor = nodes.flatMap((node) => {
        if (!node) return [];
        const mid = node.getAttribute("data-mid") ?? undefined;
        return [{ node, top: node.getBoundingClientRect().top, ...(mid ? { mid } : {}) }];
    });

    return anchor.length ? anchor : undefined;
}

/** Tries the reading line and two offsets below it so a gap or outer wrapper does not hide an inner block. */
function probeAnchor(scroller: HTMLElement, x: number, y: number) {
    let fallback: { hit: Element; row: Element } | undefined;
    for (const dy of [0, 24, 56]) {
        const hit = document.elementFromPoint(x, y + dy);
        const row = hit && scroller.contains(hit) ? hit.closest("[data-mid]") : null;
        if (!hit || !row) continue;
        if (hit !== row) return { hit, row };
        fallback ??= { hit, row };
    }
    return fallback ?? { hit: null, row: null };
}

/** The message id of the row an anchor sits inside, if any. */
export function anchorRowId(anchor: ScrollAnchor | undefined): string | undefined {
    for (const entry of anchor ?? []) {
        const id = entry.mid ?? entry.node.closest("[data-mid]")?.getAttribute("data-mid");
        if (id) return id;
    }
    return undefined;
}

/** Saved offsets of visible rows so a prepend or group merge still finds a surviving anchor. */
export type TrackedAnchor = { id: string; offset: number }[];

/** Captures a run of consecutive rows starting at `startIndex` so a group merge at a page seam never drops the anchor. */
export function captureTrackedAnchor(
    entries: { info: { id: string } }[],
    offsets: number[],
    startIndex: number,
    count = 16,
): TrackedAnchor | undefined {
    if (startIndex < 0 || startIndex >= entries.length) return undefined;
    const end = Math.min(entries.length, startIndex + count);
    const result: TrackedAnchor = [];
    for (let index = startIndex; index < end; index++) {
        result.push({ id: entries[index]!.info.id, offset: offsets[index]! });
    }
    return result;
}

/** How far the first surviving anchored row's offset moved when rows were added or removed above it. */
export function offsetShift(
    tracked: TrackedAnchor | undefined,
    entries: { info: { id: string } }[],
    offsets: number[],
) {
    if (!tracked?.length) return 0;
    for (const candidate of tracked) {
        const index = entries.findIndex((entry) => entry.info.id === candidate.id);
        if (index >= 0) return offsets[index]! - candidate.offset;
    }
    return 0;
}

function firstRowAt(scroller: HTMLElement, y: number) {
    for (const row of scroller.querySelectorAll("[data-mid]")) if (row.getBoundingClientRect().bottom > y) return row;
}

/** How far the anchor moved since it was taken, falling back to the row element or its `data-mid` in `scroller`. */
export function anchorDrift(anchor: ScrollAnchor | undefined, scroller?: ParentNode) {
    const kept = anchor?.find(({ node }) => node.isConnected);
    if (kept) return kept.node.getBoundingClientRect().top - kept.top;
    if (!scroller || !anchor) return undefined;
    const rowEntry = anchor.find((entry) => entry.mid);
    if (!rowEntry?.mid) return undefined;
    for (const candidate of scroller.querySelectorAll("[data-mid]")) {
        if (candidate.getAttribute("data-mid") === rowEntry.mid) {
            return candidate.getBoundingClientRect().top - rowEntry.top;
        }
    }
    return undefined;
}

/** Adjusts a saved anchor for user scrolling that already moved `scrollTop` before `onScroll` ran. */
export function shiftAnchor(anchor: ScrollAnchor | undefined, scrollDelta: number): ScrollAnchor | undefined {
    if (!anchor || Math.abs(scrollDelta) < 0.5) return anchor;

    return anchor.map((entry) => ({ ...entry, top: entry.top - scrollDelta }));
}

export function virtualRange(offsets: number[], viewTop: number, viewHeight: number) {
    const currentTop = Math.min(viewTop, Math.max(0, (offsets.at(-1) ?? 0) - viewHeight));
    const top = currentTop - overscan;
    const bottom = currentTop + viewHeight + overscan;
    let start = 0;
    while (start < offsets.length - 1 && offsets[start + 1] < top) start++;

    let end = start;
    while (end < offsets.length - 1 && offsets[end] < bottom) end++;

    return { start, end };
}

export function snapVirtualViewport(
    scroller: { scrollTop: number; readonly scrollHeight: number; readonly clientHeight: number },
    publish: (top: number, height: number) => void,
) {
    scroller.scrollTop = scroller.scrollHeight;
    // Publish the clamped value now; a no-op assignment need not fire a scroll event.
    publish(scroller.scrollTop, scroller.clientHeight);
}

export function scrollGestureSticks(previousTop: number, nextTop: number, distanceFromBottom: number) {
    if (nextTop < previousTop) return false;
    return distanceFromBottom < stickyThresholdPx;
}

export function shouldShowScrollToBottom(distanceFromBottom: number) {
    return distanceFromBottom >= stickyThresholdPx;
}

export function transcriptRevision(entry?: { parts: Part[] }) {
    if (!entry) return "0";
    let revision = `${entry.parts.length}`;
    for (const part of entry.parts) revision += partRevision(part);

    return revision;
}

function partRevision(part: Part) {
    if (part.type === "text" || part.type === "reasoning") return `|${part.type}:${part.text?.length ?? 0}`;
    if (part.type !== "tool_call") return "";

    return toolRevision(part);
}

function toolRevision(part: Extract<Part, { type: "tool_call" }>) {
    let revision = `|tool:${part.status}`;
    if (typeof part.output === "string") revision += `:o${part.output.length}`;

    const metadata = part.metadata;
    if (typeof metadata?.output === "string") revision += `:m${metadata.output.length}`;
    if (typeof metadata?.diff === "string") revision += `:d${metadata.diff.length}`;

    return revision;
}
