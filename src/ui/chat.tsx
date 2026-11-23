import { collapseCompaction, compactionCollapsed, showReasoning, toolGroups, waitingIndicator } from "../state/prefs";
import { compareMessages, messageRevisionKey, sessionWaiting, type MessageEntry } from "../engine/store";
import { groupAssistantEntries, ownGroups, type OwnGroups } from "./message-groups";
import { clearMessageCursor, messageCursor } from "../state/message-cursor";
import { clearReveal, revealTarget } from "./session-search";
import { createRevertBackfill } from "./revert-backfill";
import { WaitingIndicator } from "./waiting-indicator";
import { bindTranscriptKeys } from "./transcript-keys";
import { selectedSession } from "../state/selection";
import { messageProblem } from "../engine/messages";
import { holdWheelInLock } from "./chat-wheel";
import { rendererVersion } from "../plugins";
import { codeFontSize } from "../state/code";
import { TextShimmer } from "./text-shimmer";
import { messageVisible } from "./message";
import { EmptyState } from "./chat-empty";
import { IconArrowDown } from "./icons";
import { useEngine } from "../engine";
import { Row } from "./timeline-row";
import { t } from "../state/i18n";
import {
    anchorDrift,
    anchorRowId,
    captureAnchor,
    captureTrackedAnchor,
    estimatedRow,
    estimatedTimelineRow,
    offsetShift,
    resizeCompensation,
    type ScrollAnchor,
    scrollGestureSticks,
    shiftAnchor,
    shouldShowScrollToBottom,
    snapVirtualViewport,
    type TrackedAnchor,
    transcriptRevision,
    virtualRange,
} from "./timeline-virtual";
import {
    activeFindOccurrence,
    clearFindHighlights,
    findRangeVisible,
    paintFindHighlights,
    reconcileFindCounts,
    revealFindRange,
    syncTranscriptMatches,
    transcriptFindNeedle,
} from "./transcript-find";
import {
    copiedCount,
    entryResults,
    retryInFlight,
    rowContent,
    thinkingState,
    timelineEntries,
    timelineParts,
    timelineRowVisible,
} from "./timeline-state";
import {
    batch,
    createComputed,
    createEffect,
    createMemo,
    createSignal,
    For,
    on,
    onCleanup,
    onMount,
    Show,
    untrack,
} from "solid-js";

import type { PartGroup } from "./message-groups";
import type { JSX } from "solid-js";

const loadOlderAt = 1200;
// How long after the last wheel event a gesture counts as ongoing, so momentum is not a stop.
const gestureWindowMs = 250;
// The transcript column is padded by pt-14; row offsets are measured from below that padding.
const headerOffset = 56;
// How soon drawn counts replace the data's, and how long a jump keeps following its target.
const findRecountMs = 250;
const findSettleMs = 1000;
const findFollowMs = [120, 360, 800];
// Breathing room above a message jumped to from search, so it does not sit under the header.
const findMargin = 24;

/** The transcript, with `dock` (the composer) pinned to the bottom of the same scroller, so the browser scrolls both as one. */
export function Chat(props: { dock: JSX.Element }) {
    const engine = useEngine();
    const [shownCopies, setShownCopies] = createSignal<ReadonlySet<string>>(new Set());
    const allEntries = createMemo(() => {
        const id = selectedSession();
        if (!id) return [];

        const revertedAt = engine.state.sessions[id]?.revert?.messageId;
        const transcript = engine.state.transcripts[id] ?? [];
        // Nested part replacement skips transcript memos; reading each revision key subscribes to it.
        for (const entry of transcript) engine.state.revisions[messageRevisionKey(id, entry.info.id)];

        const boundary = revertedAt ? transcript.find((entry) => entry.info.id === revertedAt) : undefined;
        const kept = transcript.filter((entry) => {
            if (!revertedAt) return true;
            if (boundary) return compareMessages(entry, boundary) < 0;
            return entry.info.id < revertedAt;
        });
        // The transcript is almost always in order already; sorting it on every token cost the most.
        const ordered = kept.every((entry, index) => index === 0 || compareMessages(kept[index - 1]!, entry) <= 0);

        return ordered ? kept : kept.sort(compareMessages);
    });
    const spawnedCopy = createMemo(() => {
        const id = selectedSession();
        const session = id ? engine.state.sessions[id] : undefined;
        const source = id ? engine.state.links[id] : undefined;
        if (!id || !session || !source) return undefined;

        const copied = copiedCount(allEntries(), session.createdAt);
        if (!copied) return undefined;

        const list = allEntries();
        const shown = shownCopies().has(id);

        return {
            id,
            copied,
            ownID: list[copied]?.info.id,
            headerID: shown ? list[0].info.id : list[copied]?.info.id,
            copiedIDs: new Set(shown ? list.slice(0, copied).map((entry) => entry.info.id) : []),
            source: engine.state.sessions[source]?.title ?? "",
            shown,
        };
    });
    const entries = createMemo(() => {
        const copy = spawnedCopy();
        return copy?.ownID && !copy.shown ? allEntries().slice(copy.copied) : allEntries();
    });
    const toggleCopy = (id: string) =>
        setShownCopies((shown) => {
            const next = new Set(shown);
            if (!next.delete(id)) next.add(id);
            return next;
        });
    const sessionError = createMemo(() => {
        const id = selectedSession();
        if (!id) return null;

        const error = engine.state.errors[id];
        if (!error) return null;

        const latest = entries().at(-1);
        if (latest?.info.role !== "assistant") return error;

        const problem = messageProblem(latest.info);

        return problem && !problem.interrupted ? null : error;
    });
    const thinking = createMemo(() => {
        const id = selectedSession();
        return id ? thinkingState(entries(), engine.state.status[id]?.type) : null;
    });
    const waiting = createMemo(() => {
        const id = selectedSession();
        return id && waitingIndicator() ? sessionWaiting(engine.state, id) : null;
    });
    const retry = createMemo(() => {
        const id = selectedSession();
        const status = id ? engine.state.status[id] : undefined;
        if (status?.type === "retry") return status;

        return status?.type === "busy" ? retryInFlight(entries(), thinking()?.messageID) : undefined;
    });
    const revisionOf = (entry: MessageEntry) =>
        engine.state.revisions[messageRevisionKey(entry.info.sessionId, entry.info.id)] ?? 0;
    const visibleResults = entryResults<boolean>(revisionOf);
    const groupResults = entryResults<OwnGroups>(revisionOf);
    const timelineSource = createMemo(() => {
        const settings = `${showReasoning()}|${collapseCompaction()}|${rendererVersion()}`;
        return timelineEntries(entries(), thinking()?.messageID, (entry) =>
            visibleResults(entry, settings, () => messageVisible(entry)),
        );
    });
    const assistantGroups = createMemo(() => {
        const kinds = toolGroups();
        const settings = `${showReasoning()}|${rendererVersion()}|${JSON.stringify(kinds)}`;
        return groupAssistantEntries(timelineSource(), kinds, (entry) =>
            groupResults(entry, settings, () => ownGroups(entry, kinds)),
        );
    });
    const timeline = createMemo(() => {
        const source = timelineSource();
        const groups = assistantGroups();
        const active = thinking()?.messageID;

        return source.filter((entry, index) =>
            timelineRowVisible(entry, groups.get(entry.info.id), source[index + 1], active),
        );
    });
    const nextEntries = createMemo(() => {
        const list = timeline();
        return new Map(list.map((entry, index) => [entry.info.id, list[index + 1]]));
    });
    const thinkingOnly = (entry?: MessageEntry) =>
        !!entry && thinking()?.messageID === entry.info.id && !rowContent(entry, assistantGroups().get(entry.info.id));
    const collapsedSummary = (entry: MessageEntry) =>
        entry.info.role === "assistant" && !!entry.info.summary && collapseCompaction() && compactionCollapsed();

    // A selected subagent may be one the lean listing left out: it is looked up once, then opened.
    let sought: string | undefined;
    createEffect(() => {
        const id = selectedSession();
        if (!id || engine.state.connection !== "online") return;
        if (engine.state.sessions[id]) void engine.actions.openSession(id);
        else if (sought !== id) {
            sought = id;
            void engine.actions.findSession(id).catch(() => undefined);
        }
    });

    const revertBackfill = createRevertBackfill(engine, entries);

    let scroller!: HTMLDivElement;
    let dock!: HTMLDivElement;
    const [stick, setStick] = createSignal(true);
    const [awayFromBottom, setAwayFromBottom] = createSignal(false);
    const [viewTop, setViewTop] = createSignal(0);
    const [viewHeight, setViewHeight] = createSignal(800);
    const heights = new Map<string, number>();
    // Estimates are cached per message revision; offsets rebuild on every part delta.
    const estimates = new Map<
        string,
        { rev?: number; fontSize: number; thinking: boolean; collapsed: boolean; value: number }
    >();
    const [measured, setMeasured] = createSignal(0);
    let loadingOlder = false;
    let anchor: ScrollAnchor | undefined;
    let trackedSession: string | null | undefined;
    let trackedAnchor: TrackedAnchor | undefined;
    let pendingOffsetShift = 0;
    let compensatingMeasurement = false;
    let programmaticScrollTop: number | null = null;
    let programmaticAt = 0;
    // Only user gestures change stickiness; snaps, clamps and measurement also fire scroll events.
    let gestureAt = 0;
    let dragging = false;
    let dragStartTop = 0;
    let scrollLatchReset: ReturnType<typeof setTimeout> | undefined;

    function syncTrackedAnchor() {
        const list = untrack(timeline);
        const offs = untrack(offsets);
        const id = anchorRowId(anchor) ?? list[untrack(range).start]?.info.id;
        const index = id ? list.findIndex((entry) => entry.info.id === id) : -1;
        trackedAnchor = captureTrackedAnchor(list, offs, index);
    }

    function takeAnchor() {
        anchor = untrack(stick) ? undefined : captureAnchor(scroller, headerOffset + 8);
        syncTrackedAnchor();
    }

    function setScrollTop(target: number) {
        const before = scroller.scrollTop;
        scroller.scrollTop = Math.max(0, target);
        const after = scroller.scrollTop;
        if (Math.abs(after - before) >= 0.5) {
            programmaticScrollTop = after;
            programmaticAt = performance.now();
        }
    }

    function rowEstimate(
        entry: MessageEntry,
        groups: PartGroup[] | undefined,
        fontSize: number,
        thinking: boolean,
        collapsed: boolean,
    ) {
        const rev = engine.state.revisions[messageRevisionKey(entry.info.sessionId, entry.info.id)];
        const cached = estimates.get(entry.info.id);
        if (
            cached &&
            cached.rev === rev &&
            cached.fontSize === fontSize &&
            cached.thinking === thinking &&
            cached.collapsed === collapsed
        )
            return cached.value;

        const value = estimatedTimelineRow(entry, fontSize, timelineParts(entry, groups), thinking, collapsed);
        estimates.set(entry.info.id, { rev, fontSize, thinking, collapsed, value });

        return value;
    }

    const offsets = createMemo(() => {
        measured();

        const list = timeline();
        const fontSize = codeFontSize();
        const result = new Array<number>(list.length + 1);
        result[0] = 0;

        const groups = assistantGroups();
        for (let index = 0; index < list.length; index++) {
            const entry = list[index];
            const height =
                heights.get(entry.info.id) ??
                rowEstimate(entry, groups.get(entry.info.id), fontSize, thinkingOnly(entry), collapsedSummary(entry));
            result[index + 1] = result[index] + height;
        }

        return result;
    });

    // Runs before `range`/`slice` so prepend shifts update `viewTop` first and never unmount visible rows.
    createComputed(() => {
        const id = selectedSession();
        const list = timeline();
        const offs = offsets();
        if (id !== trackedSession) {
            trackedSession = id;
            trackedAnchor = undefined;
            pendingOffsetShift = 0;
            return;
        }
        if (trackedAnchor && !untrack(stick) && !compensatingMeasurement) {
            const delta = offsetShift(trackedAnchor, list, offs);
            if (Math.abs(delta) >= 1) {
                setViewTop(Math.max(0, untrack(viewTop) + delta));
                pendingOffsetShift += delta;
            }
        }
        const refId =
            anchorRowId(anchor) ??
            list[
                virtualRange(offs, untrack(stick) ? Number.POSITIVE_INFINITY : untrack(viewTop), untrack(viewHeight))
                    .start
            ]?.info.id;
        const refIndex = refId ? list.findIndex((entry) => entry.info.id === refId) : -1;
        trackedAnchor = captureTrackedAnchor(list, offs, refIndex);
    });

    // Stuck to the bottom, the last rows render before the snap lands, never the top ones first.
    const range = createMemo(() =>
        virtualRange(offsets(), stick() ? Number.POSITIVE_INFINITY : viewTop(), viewHeight()),
    );

    const slice = createMemo(() => timeline().slice(range().start, range().end));

    function measureMounted() {
        let changed = false;
        for (const row of scroller.querySelectorAll<HTMLElement>("[data-mid]")) {
            const id = row.dataset.mid;
            if (!id) continue;
            const next = row.getBoundingClientRect().height;
            if (next === 0) continue;
            const previous = heights.get(id) ?? estimates.get(id)?.value ?? estimatedRow;
            if (Math.abs(next - previous) < 1) continue;
            heights.set(id, next);
            changed = true;
        }

        return changed;
    }

    function applyMeasurement(changed: boolean, shift: number) {
        const prevTop = scroller.scrollTop;
        if (Math.abs(shift) >= 1) setScrollTop(prevTop + shift);
        if (!changed && Math.abs(scroller.scrollTop - prevTop) < 1) return false;
        compensatingMeasurement = true;
        try {
            batch(() => {
                if (changed) setMeasured((value) => value + 1);
                setViewTop(scroller.scrollTop);
            });
        } finally {
            compensatingMeasurement = false;
        }

        return true;
    }

    /** Measures mounted rows and cancels any above-viewport drift synchronously before the next paint. */
    function settleMountedRows(refAnchor: ScrollAnchor | undefined) {
        for (let pass = 0; pass < 12; pass++) {
            const drift = anchorDrift(refAnchor, scroller) ?? 0;
            const changed = measureMounted();
            const hitTop = drift < 0 && scroller.scrollTop <= 0;
            const shift = hitTop ? 0 : drift;
            if (!applyMeasurement(changed, shift)) break;
            if (hitTop || (shift < 0 && scroller.scrollTop === 0)) break;
        }
        takeAnchor();
    }

    function recordObservations(observations: ResizeObserverEntry[], viewportTop: number) {
        let deltaAbove = 0;
        let changed = false;
        for (const observation of observations) {
            const row = observation.target as HTMLElement;
            const id = row.dataset.mid;
            if (!id) continue;
            const next = observation.borderBoxSize[0]?.blockSize ?? row.offsetHeight;
            if (next === 0) continue;
            const previous = heights.get(id) ?? estimates.get(id)?.value ?? estimatedRow;
            if (Math.abs(next - previous) < 1) continue;
            heights.set(id, next);
            changed = true;
            deltaAbove += resizeCompensation(previous, next, row.getBoundingClientRect().bottom, viewportTop);
        }

        return { changed, deltaAbove };
    }

    const observer = new ResizeObserver((observations) => {
        if (!scroller) return;
        const locked = !untrack(stick) && !dragging;
        const currentAnchor = locked ? shiftAnchor(anchor, scroller.scrollTop - untrack(viewTop)) : undefined;
        const drift = locked ? anchorDrift(currentAnchor, scroller) : undefined;
        const { changed, deltaAbove } = recordObservations(observations, scroller.getBoundingClientRect().top);
        if (!changed) return;
        if (untrack(stick)) {
            setMeasured((value) => value + 1);
            return;
        }
        if (dragging) {
            compensatingMeasurement = true;
            try {
                setMeasured((value) => value + 1);
            } finally {
                compensatingMeasurement = false;
            }
            return;
        }
        applyMeasurement(true, drift ?? deltaAbove);
        settleMountedRows(currentAnchor);
    });
    onCleanup(() => observer.disconnect());

    // A search hit or focused element is never brought into view behind the dock; the caret in it would scroll on each key.
    function padForDock(focused: EventTarget | null) {
        const inDock = focused instanceof Node && dock.contains(focused);
        scroller.style.scrollPaddingBottom = inDock ? "0px" : `${dock.offsetHeight}px`;
    }

    const viewportObserver = new ResizeObserver(() => {
        padForDock(document.activeElement);
        // Snap before publishing: browser clamping as the dock grows would otherwise make the range jump.
        if (untrack(stick)) snapViewportToBottom();
        else publishViewport();

        const top = scroller.scrollTop;

        if (untrack(stick)) return;

        const distance = scroller.scrollHeight - top - scroller.clientHeight;
        setAwayFromBottom(shouldShowScrollToBottom(distance));
    });
    onMount(() => {
        viewportObserver.observe(scroller);
        viewportObserver.observe(dock);
    });
    onCleanup(() => viewportObserver.disconnect());

    // Runs under the row's owner, so the row stops being observed (and retained) when it unmounts.
    function measureRow(element: HTMLDivElement) {
        observer.observe(element);
        onCleanup(() => observer.unobserve(element));
    }

    function publishViewport() {
        batch(() => {
            setViewTop(scroller.scrollTop);
            setViewHeight(scroller.clientHeight);
        });
    }

    function snapIfStuck() {
        if (!untrack(stick)) return;
        snapViewportToBottom();
    }

    function snapViewportToBottom() {
        const before = scroller.scrollTop;
        snapVirtualViewport(scroller, (top, height) => {
            if (Math.abs(top - before) >= 0.5) {
                programmaticScrollTop = top;
                programmaticAt = performance.now();
            }
            batch(() => {
                setViewTop(top);
                setViewHeight(height);
            });
        });
    }

    // Search reads the rows the timeline draws, part by part, so results follow streaming output and older pages.
    const partsOfRow = (entry: MessageEntry) => timelineParts(entry, assistantGroups().get(entry.info.id));
    const rowAtViewTop = () => {
        const top = viewTop() - headerOffset;
        const index = offsets().findIndex((_, at) => (offsets()[at + 1] ?? Infinity) > top);
        return Math.max(0, index);
    };
    createEffect(() => syncTranscriptMatches(timeline(), partsOfRow, rowAtViewTop));

    const findTarget = createMemo(
        () => {
            const value = transcriptFindNeedle();
            const occurrence = activeFindOccurrence();
            if (!value || !occurrence) return undefined;

            return { key: JSON.stringify([value, occurrence.unit, occurrence.index]), rowId: occurrence.rowId };
        },
        undefined,
        { equals: (left, right) => left?.key === right?.key },
    );
    // A sidebar result whose words the find bar cannot show still lands on its message, ringed.
    const revealRow = createMemo(() => (findTarget() ? undefined : revealTarget(selectedSession() ?? "")));
    const [landed, setLanded] = createSignal("");
    let landedAt = 0;

    // Highlights repaint a frame after the query, cursor, mounted rows or their contents change.
    let findRaf = 0;
    let recount: ReturnType<typeof setTimeout> | undefined;
    let drawnCounts: ReadonlyMap<string, number> = new Map();
    function paintFind() {
        cancelAnimationFrame(findRaf);
        findRaf = requestAnimationFrame(() => {
            const value = untrack(transcriptFindNeedle);
            const target = untrack(findTarget);
            const painted = paintFindHighlights(scroller, value, untrack(activeFindOccurrence));
            // Recounted a moment after drawing, with the latest counts; a live reply never holds still long enough to wait for.
            drawnCounts = painted.counts;
            if (value && recount === undefined)
                recount = setTimeout(() => {
                    recount = undefined;
                    reconcileFindCounts(drawnCounts);
                }, findRecountMs);
            // A jump that a late page load or resize carried away from its row goes back to the row.
            const settled = Date.now() - landedAt >= findSettleMs;
            if (target && !painted.unit && !settled && untrack(landed) === target.key) setLanded("");
            if (!target || !painted.active) return;

            const inset = dock.offsetHeight;
            const fresh = target.key !== untrack(landed);
            // A row that keeps growing after the jump (an opened row, a late redraw) is followed for a moment.
            const settling = Date.now() - landedAt < findSettleMs && !findRangeVisible(painted.active, scroller, inset);
            if (!fresh && !settling) return;

            setStick(false);
            setAwayFromBottom(true);
            revealFindRange(painted.active, scroller, inset);
            // Resizes compensate against the anchor; one taken before this jump would undo it.
            takeAnchor();
            publishViewport();
            if (fresh) {
                landedAt = Date.now();
                for (const delay of findFollowMs) setTimeout(paintFind, delay);
            }
            setLanded(target.key);
        });
    }
    createEffect(() => {
        if (!transcriptFindNeedle()) setLanded("");
    });
    createEffect(() => {
        transcriptFindNeedle();
        findTarget();
        viewTop();
        measured();
        entries();
        paintFind();
    });
    const contentObserver = new MutationObserver(() => {
        if (untrack(transcriptFindNeedle)) paintFind();
    });
    onMount(() => contentObserver.observe(scroller, { childList: true, subtree: true, characterData: true }));
    onCleanup(() => {
        contentObserver.disconnect();
        cancelAnimationFrame(findRaf);
        clearTimeout(recount);
        clearFindHighlights();
    });

    /**
     * Brings a message into view by index rather than by element: the row is usually unmounted, so
     * there is nothing to call `scrollIntoView` on until after the jump lands.
     *
     * Rows above the target that have never been measured contribute estimated heights, so the first
     * jump is approximate. Re-reading the offsets on the next frame, once the real heights have been
     * observed, settles it without a visible second scroll in the common case.
     */
    function scrollToMessage(messageId: string) {
        const index = timeline().findIndex((entry) => entry.info.id === messageId);
        if (index < 0) return false;

        const place = () => {
            const target = Math.max(0, headerOffset + offsets()[index] - findMargin);
            setScrollTop(target);
            publishViewport();
            settleMountedRows(undefined);
        };

        batch(() => {
            setStick(false);
            setAwayFromBottom(true);
        });
        place();
        requestAnimationFrame(place);

        return true;
    }

    // Brings the target's row into view until its occurrence is drawn; after that the occurrence itself is centred.
    createEffect(() => {
        const target = findTarget();
        const row = target?.rowId ?? revealRow();
        if (!row || (target && landed() === target.key)) return;

        // Retried as heights are measured, since an unmeasured region moves the target's offset.
        measured();
        untrack(() => scrollToMessage(row));
    });

    createEffect(
        on(selectedSession, () => {
            anchor = undefined;
            trackedAnchor = undefined;
            pendingOffsetShift = 0;
            clearReveal();
            clearMessageCursor();
            heights.clear();
            estimates.clear();
            setScrollTop(0);
            batch(() => {
                setMeasured((value) => value + 1);
                setStick(true);
                setAwayFromBottom(false);
                setViewTop(0);
                setViewHeight(scroller.clientHeight);
            });
            // Snap once keyed content has laid out; the top reset keeps the interim frame from going blank.
            requestAnimationFrame(snapIfStuck);
        }),
    );

    // Applies prepend / above-anchor offset shifts right after DOM spacers update, synchronously before paint.
    createEffect(() => {
        timeline();
        offsets();
        if (pendingOffsetShift === 0) return;
        const shift = pendingOffsetShift;
        pendingOffsetShift = 0;
        if (untrack(stick)) return;
        // `createComputed` already added `shift` to `viewTop`; any remaining diff is an unconsumed user scroll.
        const pendingUserDelta = scroller.scrollTop - (untrack(viewTop) - shift);
        const currentAnchor = shiftAnchor(anchor, pendingUserDelta);
        setScrollTop(scroller.scrollTop + shift);
        if (Math.abs(scroller.scrollTop - untrack(viewTop)) >= 0.5) {
            compensatingMeasurement = true;
            try {
                setViewTop(scroller.scrollTop);
            } finally {
                compensatingMeasurement = false;
            }
        }
        if (dragging) takeAnchor();
        else settleMountedRows(currentAnchor);
    });

    // Untracked stick: growth follows the bottom, but entering the stick zone by hand never scrolls.
    createEffect(() => {
        const last = entries().at(-1);
        transcriptRevision(last);
        offsets();
        sessionError();
        thinking();
        waiting();
        if (untrack(stick)) {
            queueMicrotask(snapIfStuck);
            return;
        }
        queueMicrotask(() => {
            const distance = scroller.scrollHeight - scroller.scrollTop - scroller.clientHeight;
            setAwayFromBottom(shouldShowScrollToBottom(distance));
        });
    });

    const gesture = () => (gestureAt = Date.now());
    const releaseDrag = () => {
        if (!dragging) return;
        dragging = false;
        const top = scroller.scrollTop;
        const distance = scroller.scrollHeight - top - scroller.clientHeight;
        const nextStick = scrollGestureSticks(dragStartTop, top, distance);
        batch(() => {
            setStick(nextStick);
            setAwayFromBottom(!nextStick && shouldShowScrollToBottom(distance));
        });
        if (!nextStick) settleMountedRows(captureAnchor(scroller, headerOffset + 8));
        maybeLoadOlder(scroller.scrollTop);
    };
    const releaseDragOnMove = (event: MouseEvent) => {
        if (dragging && event.buttons === 0) releaseDrag();
    };
    window.addEventListener("pointerup", releaseDrag);
    window.addEventListener("pointercancel", releaseDrag);
    window.addEventListener("blur", releaseDrag);
    window.addEventListener("mousemove", releaseDragOnMove);
    onCleanup(() => {
        clearTimeout(scrollLatchReset);
        window.removeEventListener("pointerup", releaseDrag);
        window.removeEventListener("pointercancel", releaseDrag);
        window.removeEventListener("blur", releaseDrag);
        window.removeEventListener("mousemove", releaseDragOnMove);
    });

    function consumeProgrammaticScroll(top: number) {
        if (programmaticScrollTop === null) return false;
        const expected = programmaticScrollTop;
        programmaticScrollTop = null;

        return performance.now() - programmaticAt < 100 && Math.abs(top - expected) <= 1;
    }

    function markScrollActive(userGesture: boolean) {
        if (!userGesture && !scroller.classList.contains("transcript-scroll-active")) return;
        scroller.classList.add("transcript-scroll-active");
        clearTimeout(scrollLatchReset);
        scrollLatchReset = setTimeout(() => scroller.classList.remove("transcript-scroll-active"), gestureWindowMs);
    }

    function onScroll() {
        const top = scroller.scrollTop;
        if (consumeProgrammaticScroll(top)) return;

        const previous = untrack(viewTop);
        const userGesture = dragging || Date.now() - gestureAt < gestureWindowMs;
        if (userGesture) {
            const distance = scroller.scrollHeight - top - scroller.clientHeight;
            const nextStick = scrollGestureSticks(previous, top, distance);
            batch(() => {
                setStick(nextStick);
                setAwayFromBottom(!nextStick && shouldShowScrollToBottom(distance));
            });
        }
        // Taken before the rows for the new position mount, so their real heights count as drift.
        const snap = untrack(stick) ? undefined : captureAnchor(scroller, headerOffset + 8);
        batch(() => {
            setViewTop(top);
            setViewHeight(scroller.clientHeight);
        });
        if (!untrack(stick) && !dragging) settleMountedRows(snap);
        else takeAnchor();

        markScrollActive(userGesture);
        maybeLoadOlder(scroller.scrollTop);
    }

    function maybeLoadOlder(top: number) {
        const id = selectedSession();
        // A stuck view's top positions are synthetic (resets, measurement), so only a user scroll pages history.
        if (!id || loadingOlder || untrack(stick) || top > loadOlderAt || !engine.state.cursors[id]) return;

        loadingOlder = true;
        void engine.actions
            .loadOlder(id)
            .catch((cause: unknown) =>
                engine.actions.notice({
                    message: cause instanceof Error ? cause.message : String(cause),
                    variant: "error",
                }),
            )
            .finally(() => {
                loadingOlder = false;
            });
    }

    function scrollToBottom() {
        batch(() => {
            setStick(true);
            setAwayFromBottom(false);
        });
        snapViewportToBottom();
        requestAnimationFrame(snapIfStuck);
    }

    bindTranscriptKeys({
        rows: timeline,
        scroller: () => scroller,
        dock: () => dock,
        headerOffset,
        scrollToMessage,
        scrollToBottom,
        gesture,
        copied: () =>
            engine.actions.notice({ message: t("drift.markdown.copied"), variant: "success", duration: 1500 }),
    });

    return (
        <div class="relative min-h-0 flex-1">
            <div
                ref={scroller}
                class="transcript-scroll h-full overflow-x-hidden overflow-y-auto"
                onScroll={onScroll}
                onWheel={(event) => {
                    gesture();
                    if (event.deltaY < 0 && untrack(stick)) {
                        batch(() => {
                            setStick(false);
                            setAwayFromBottom(
                                shouldShowScrollToBottom(
                                    scroller.scrollHeight - scroller.scrollTop - scroller.clientHeight,
                                ),
                            );
                        });
                        takeAnchor();
                    }
                    holdWheelInLock(event);
                }}
                onPointerDown={(event) => {
                    // A press in the composer is typing, not scrolling; the scrollbar sits past clientWidth.
                    if (!dock.contains(event.target as Node)) gesture();
                    const rect = scroller.getBoundingClientRect();
                    dragging = event.target === scroller && event.clientX >= rect.left + scroller.clientWidth;
                    if (dragging) dragStartTop = scroller.scrollTop;
                }}
                onTouchStart={gesture}
            >
                <div class="flex min-h-full flex-col">
                    <Show when={selectedSession()} keyed fallback={<EmptyState />}>
                        <div class="flex-1">
                            <div class="transcript-column fade-in relative mx-auto box-content max-w-3xl px-4 pt-14 pb-6 select-text">
                                <Show
                                    when={
                                        timeline().length === 0 &&
                                        (revertBackfill() ||
                                            (!engine.state.loaded[selectedSession()!] &&
                                                engine.state.connection === "online")) &&
                                        !sessionError()
                                    }
                                >
                                    <div
                                        class="flex justify-center pt-8 text-sm select-none"
                                        role="status"
                                        aria-live="polite"
                                    >
                                        <TextShimmer text={t("common.loading")} />
                                    </div>
                                </Show>
                                <div aria-hidden="true" style={{ height: `${offsets()[range().start]}px` }} />
                                <For each={slice()}>
                                    {(entry) => (
                                        <Row
                                            entry={entry}
                                            next={nextEntries().get(entry.info.id)}
                                            nextThinking={thinkingOnly(nextEntries().get(entry.info.id))}
                                            groups={assistantGroups().get(entry.info.id)}
                                            thinking={thinking()?.messageID === entry.info.id && !retry() && !waiting()}
                                            thinkingCompaction={thinking()?.compaction}
                                            thinkingHeading={thinking()?.heading}
                                            retry={thinking()?.messageID === entry.info.id ? retry() : undefined}
                                            terminalError={!nextEntries().get(entry.info.id) && !!sessionError()}
                                            found={revealRow() === entry.info.id || messageCursor() === entry.info.id}
                                            measure={measureRow}
                                            copy={spawnedCopy()?.headerID === entry.info.id ? spawnedCopy() : undefined}
                                            copied={!!spawnedCopy()?.copiedIDs.has(entry.info.id)}
                                            instruction={spawnedCopy()?.ownID === entry.info.id}
                                            toggleCopy={toggleCopy}
                                        />
                                    )}
                                </For>
                                <div
                                    aria-hidden="true"
                                    style={{ height: `${(offsets().at(-1) ?? 0) - offsets()[range().end]}px` }}
                                />
                                <Show when={!sessionError() && waiting()}>
                                    {(work) => <WaitingIndicator work={work()} />}
                                </Show>
                                <Show when={sessionError()}>
                                    {(error) => (
                                        <div role="alert">
                                            <div class="rounded-lg border border-danger/40 bg-danger/10 px-3 py-2 text-sm break-words text-danger">
                                                {error()}
                                            </div>
                                        </div>
                                    )}
                                </Show>
                            </div>
                        </div>
                    </Show>
                    <div
                        ref={dock}
                        class="composer-dock shrink-0 px-4 pb-4"
                        onFocusIn={(event) => padForDock(event.target)}
                        onFocusOut={(event) => padForDock(event.relatedTarget)}
                    >
                        <button
                            type="button"
                            title={t("drift.chat.scrollToLatest")}
                            aria-label={t("drift.chat.scrollToLatest")}
                            class="group absolute bottom-full left-1/2 z-10 mb-2 flex size-9 -translate-x-1/2 items-center justify-center rounded-full border border-edge-strong bg-overlay/95 text-ink-muted shadow-lg shadow-black/25 backdrop-blur transition-[opacity,translate,background-color,border-color,color,scale] duration-200 ease-out hover:border-accent/50 hover:bg-raised hover:text-ink active:scale-95"
                            classList={{
                                "pointer-events-auto translate-y-0 opacity-100": awayFromBottom(),
                                "pointer-events-none translate-y-2 opacity-0": !awayFromBottom(),
                            }}
                            onClick={scrollToBottom}
                        >
                            <IconArrowDown class="size-4 transition-transform duration-200 group-hover:translate-y-0.5" />
                        </button>
                        {props.dock}
                    </div>
                </div>
            </div>
        </div>
    );
}
