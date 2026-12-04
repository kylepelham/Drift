import { createEngineState, putTasks } from "../src/engine/store";
import { expect, test } from "bun:test";

import type { Session, TaskRecord } from "../src/engine/native/client";
import type { ProcessRecord } from "../src/engine/processes";
import type { ToolPart } from "../src/engine/parts";

if (!("localStorage" in globalThis))
    Object.defineProperty(globalThis, "localStorage", { value: { getItem: () => null, setItem: () => undefined } });

function shell(overrides: Partial<ToolPart> = {}): ToolPart {
    return {
        id: "part_sh",
        type: "tool_call",
        name: "bash",
        sessionId: "parent",
        messageId: "message",
        callId: "call_sh",
        status: "running",
        input: { command: "sleep 60" },
        startedAt: 1,
        ...overrides,
    } as ToolPart;
}

function worker(mode: TaskRecord["mode"]): TaskRecord {
    return {
        id: "tsk",
        parentSessionId: "parent",
        sessionId: "worker",
        callId: "call_task",
        description: "look around",
        agent: "explore",
        mode,
        reason: "requested",
        state: "running",
        delivered: false,
        held: false,
        createdAt: 1,
    };
}

const launch = {
    id: "part_task",
    type: "tool_call",
    name: "task",
    sessionId: "parent",
    messageId: "message",
    callId: "call_task",
    status: "running",
    input: { description: "look around", subagent_type: "explore" },
    metadata: { sessionId: "worker", taskId: "tsk" },
    startedAt: 1,
} as ToolPart;

function busyParent(visibility: Session["visibility"] = "sibling") {
    const [state, set] = createEngineState();
    set("sessions", "parent", { id: "parent", visibility } as Session);
    set("status", "parent", { type: "busy" });

    return { state, set };
}

test("a command the turn waits for may go on in the background, and one already there may come to the front", async () => {
    const { toolMove } = await import("../src/ui/front-control");
    const { state, set } = busyParent();
    expect(toolMove(state, shell())).toEqual({ kind: "background" });
    expect(toolMove(state, shell({ status: "done" } as Partial<ToolPart>))).toBeNull();

    const backgrounded = shell({ status: "done", metadata: { processId: "proc" } } as Partial<ToolPart>);
    expect(toolMove(state, backgrounded)).toBeNull();
    set("processes", "parent", [{ id: "proc", sessionId: "parent", state: "running" } as ProcessRecord]);
    expect(toolMove(state, backgrounded)).toEqual({ kind: "front", front: { processId: "proc" } });

    set("status", "parent", { type: "idle" });
    expect(toolMove(state, shell())).toBeNull();
    expect(toolMove(state, backgrounded)).toBeNull();
});

test("only a conversation's own subagent moves, each way while the conversation works", async () => {
    const { toolMove } = await import("../src/ui/front-control");
    const { state, set } = busyParent();
    putTasks(set, state, "parent", [worker("foreground")]);
    expect(toolMove(state, launch)).toEqual({ kind: "background" });

    putTasks(set, state, "parent", [worker("background")]);
    expect(toolMove(state, launch)).toEqual({ kind: "front", front: { taskId: "tsk" } });

    const nested = busyParent("hidden");
    putTasks(nested.set, nested.state, "parent", [worker("foreground")]);
    expect(toolMove(nested.state, launch)).toBeNull();
});
