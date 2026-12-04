import { backgroundRun, delegatedChildId, delegatedTaskStatus } from "./tool-delegation";
import { sessionBusy, taskActive, type EngineState } from "../engine/store";
import { toolInput, toolMetadata } from "../engine/parts";
import { useEngine } from "../engine";
import { t } from "../state/i18n";
import { Show } from "solid-js";

import type { ToolPart } from "../engine/parts";

type Move = { kind: "background" } | { kind: "front"; front: { processId: string } | { taskId: string } };

/** A command or the conversation's own subagent its turn waits for, which may go on in the background instead. */
function movableNow(state: EngineState, part: ToolPart) {
    if (!sessionBusy(state, part.sessionId)) return false;
    if (part.name === "bash")
        return part.status === "running" && toolInput(part).background !== true && !toolMetadata(part)?.processId;
    if (part.name !== "task" || backgroundRun(state, part)) return false;
    const child = delegatedChildId(state, part);

    return (
        state.sessions[part.sessionId]?.visibility === "sibling" &&
        !!child &&
        delegatedTaskStatus(state, part, child) === "running"
    );
}

/** A command or subagent left running in the background while its conversation works, which the turn may wait for. */
function frontable(state: EngineState, part: ToolPart): Move | null {
    if (!sessionBusy(state, part.sessionId)) return null;
    const processId = toolMetadata(part)?.processId;
    if (part.name === "bash" && typeof processId === "string") {
        const running = state.processes[part.sessionId]?.some(
            (process) => process.id === processId && process.state === "running",
        );
        return running ? { kind: "front", front: { processId } } : null;
    }
    const task = backgroundRun(state, part)?.task;

    return task && taskActive(task) ? { kind: "front", front: { taskId: task.id } } : null;
}

export function toolMove(state: EngineState, part: ToolPart): Move | null {
    if (movableNow(state, part)) return { kind: "background" };

    return frontable(state, part);
}

/** Inside a tool row's header: moves its call to the background, or brings it to the front, without opening the row. */
export function ToolMove(props: { part: ToolPart; what: string }) {
    const engine = useEngine();
    const move = () => toolMove(engine.state, props.part);
    const act = (event: Event, chosen: Move) => {
        event.stopPropagation();
        event.preventDefault();
        if (chosen.kind === "background") void engine.actions.moveToBackground(props.part.sessionId, props.part.callId);
        else void engine.actions.bringToFront(props.part.sessionId, chosen.front, props.what);
    };

    return (
        <Show when={move()}>
            {(chosen) => (
                <span
                    role="button"
                    tabIndex={0}
                    class="shrink-0 rounded-md border border-edge px-1.5 py-px text-xs text-ink-faint transition-colors hover:border-accent/50 hover:text-ink"
                    title={t(chosen().kind === "background" ? "drift.front.backgroundHint" : "drift.front.frontHint")}
                    onClick={(event) => act(event, chosen())}
                    onKeyDown={(event) => {
                        if (event.key === "Enter" || event.key === " ") act(event, chosen());
                    }}
                >
                    {t(chosen().kind === "background" ? "drift.front.background" : "drift.front.front")}
                </span>
            )}
        </Show>
    );
}

/** A dock row's button that has its conversation's running turn wait for this work before its next step. */
export function FrontButton(props: {
    sessionId: string;
    front: { processId: string } | { taskId: string };
    what: string;
}) {
    const engine = useEngine();

    return (
        <Show when={sessionBusy(engine.state, props.sessionId)}>
            <button
                class="shrink-0 rounded-md border border-edge px-2 py-0.5 transition-colors hover:border-accent/50 hover:text-ink"
                title={t("drift.front.frontHint")}
                onClick={() => void engine.actions.bringToFront(props.sessionId, props.front, props.what)}
            >
                {t("drift.front.front")}
            </button>
        </Show>
    );
}
