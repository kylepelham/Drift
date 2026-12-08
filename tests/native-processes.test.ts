import { callProcess, mergeProcesses, processTiming, putProcesses } from "../src/engine/processes";
import { createEngineState } from "../src/engine/store";
import { createActions } from "../src/engine/actions";
import { expect, test } from "bun:test";

import type { ProcessRecord } from "../src/engine/processes";
import type { Client } from "../src/engine/native/client";
import type { EngineState } from "../src/engine/store";
import type { ToolPart } from "../src/engine/parts";

if (!("localStorage" in globalThis))
    Object.defineProperty(globalThis, "localStorage", { value: { getItem: () => null, setItem: () => undefined } });

function processRecord(id: string, overrides: Partial<ProcessRecord> = {}): ProcessRecord {
    return {
        id,
        sessionId: "session",
        command: "npm run dev",
        description: "dev server",
        state: "running",
        startedAt: 1,
        log: `C:/logs/${id}.log`,
        ...overrides,
    };
}

test("an ended process is never brought back to running by a snapshot that raced its end", () => {
    const ended = processRecord("a", { state: "exited", exitCode: 0, endedAt: 5 });

    const merged = mergeProcesses([ended], [processRecord("a"), processRecord("b", { startedAt: 2 })]);

    expect(merged.map((record) => [record.id, record.state])).toEqual([
        ["a", "exited"],
        ["b", "running"],
    ]);
});

test("a command moved to the background runs and keeps time as long as its process does", () => {
    const state = { processes: { session: [processRecord("p1", { startedAt: 100 })] } } as unknown as EngineState;
    const call = {
        type: "tool_call",
        name: "bash",
        sessionId: "session",
        status: "done",
        metadata: { processId: "p1" },
    } as unknown as ToolPart;

    expect(processTiming(callProcess(state, call)!)).toEqual({
        status: "running",
        time: { start: 100, end: undefined },
    });
    state.processes.session = [processRecord("p1", { startedAt: 100, state: "exited", endedAt: 400 })];
    expect(processTiming(callProcess(state, call)!)).toEqual({ status: "completed", time: { start: 100, end: 400 } });
    expect(callProcess(state, { ...call, name: "read" } as ToolPart)).toBeUndefined();
});

test("the dock lists a conversation's processes while any runs, newest first", async () => {
    const { dockProcesses } = await import("../src/ui/process-row");
    const running = processRecord("b", { startedAt: 2 });
    const ended = processRecord("a", { state: "stopped" });

    expect(dockProcesses([ended, running]).map((record) => record.id)).toEqual(["b", "a"]);
    expect(dockProcesses([ended])).toEqual([]);
    expect(dockProcesses(undefined)).toEqual([]);
});

test("opening a conversation loads its processes, and stopping one records what the engine says", async () => {
    const [state, set] = createEngineState();
    const stopped: string[] = [];
    const client = {
        messages: async () => [],
        todos: async () => [],
        tasks: async () => [],
        processes: async () => [processRecord("a")],
        browser: async () => null,
        stopProcess: async (id: string) => {
            stopped.push(id);
            return processRecord(id, { state: "stopped" });
        },
    } as unknown as Client;
    const actions = createActions(
        () => client,
        state,
        set,
        () => ({}),
    );

    await actions.reconcileSession("session");
    expect(state.processes.session?.map((record) => record.state)).toEqual(["running"]);

    await actions.stopProcess("a");
    expect(stopped).toEqual(["a"]);
    expect(state.processes.session?.map((record) => record.state)).toEqual(["stopped"]);

    putProcesses(set, state, "session", [processRecord("a")]);
    expect(state.processes.session?.[0]?.state).toBe("stopped");
});

test("an open dock row reads its process's output, and one the engine no longer has reads as empty", async () => {
    const [state, set] = createEngineState();
    const client = {
        processOutput: async (id: string) => {
            if (id === "gone") throw new Error("404 process not found");
            return { output: "compiling\nready on 5173\n" };
        },
    } as unknown as Client;
    const actions = createActions(
        () => client,
        state,
        set,
        () => ({}),
    );

    expect(await actions.processOutput("a")).toBe("compiling\nready on 5173\n");
    expect(await actions.processOutput("gone")).toBe("");
});

test("a process's running time reads as a person would say it", async () => {
    const { processSpan } = await import("../src/ui/process-row");

    expect(processSpan(6_400)).toBe("6 s");
    expect(processSpan(125_000)).toBe("2 min 5 s");
    expect(processSpan(3_725_000)).toBe("1 h 2 min");
    expect(processSpan(-5)).toBe("0 s");
});
