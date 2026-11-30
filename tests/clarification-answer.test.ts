import { entrySearchText, transcriptMatches } from "../src/state/transcript-search";
import { clarificationAnswer, ownParts } from "../src/ui/clarification-answer";
import { messageText } from "../src/engine/store";
import { expect, test } from "bun:test";

import type { MessageEntry } from "../src/engine/store";
import type * as TypeScript from "typescript";

if (!("localStorage" in globalThis))
    Object.defineProperty(globalThis, "localStorage", {
        value: { getItem: () => null, setItem: () => undefined },
    });

const requestID = "que_A1b2C3d4";
const single = { header: "Color", question: "Which color?", answers: ["Blue"] };
const items = [
    { header: "Colors", question: "Which colors?", answers: ["Blue", "Green, teal"] },
    {
        header: "Notes",
        question: "Any notes?\nInclude details.",
        answers: ["  Keep raw\n\ntext <unchanged>\r\nwith spaces  "],
    },
    { header: "Missing", question: "Anything else?", answers: [] },
];
const legacyBody =
    "Which colors?\nBlue, Green, teal\n\nAny notes?\nKeep raw\ntext <unchanged>\n\nAnything else?\nUnanswered";
const legacyText = `Answer to clarification ${requestID}:\n${legacyBody}`;

function entry(text = legacyText): MessageEntry {
    return {
        info: {
            id: "u1",
            sessionId: "s1",
            role: "user",
            createdAt: 1,
            status: "done",
            cost: 0,
            usage: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0 },
            agent: "plan",
            model: { provider: "openai", model: "gpt-6-astra" },
        },
        parts: [{ id: "p1", messageId: "u1", sessionId: "s1", type: "text", text }],
    };
}

function structured(rows = items) {
    return {
        ...entry(),
        parts: [
            {
                id: "p1",
                messageId: "u1",
                sessionId: "s1",
                type: "clarification" as const,
                requestId: requestID,
                items: rows,
            },
        ],
    };
}

test("native clarification search uses rendered questions and answers, not headers or empty-answer UI", () => {
    const message = structured();
    expect(entrySearchText(message)).toBe(clarificationAnswer(message)!.text);
    for (const query of ["which colors?", "include details.", "Green, teal", "text <unchanged>", "anything else?"])
        expect(transcriptMatches([message], query)).toMatchObject([{ messageId: "u1", count: 1 }]);
    for (const query of [requestID, "Answer to clarification", "Missing", "Unanswered"])
        expect(transcriptMatches([message], query)).toEqual([]);

    const repeated = structured([{ ...single, question: "Blue or not Blue?", answers: ["Blue", "Blue"] }]);
    expect(transcriptMatches([repeated], "blue")).toMatchObject([{ messageId: "u1", count: 4 }]);
});

test("legacy search preserves the full displayed body but excludes the protocol prefix", () => {
    const message = entry();
    expect(entrySearchText(message)).toBe(legacyBody);
    for (const query of ["Which colors?", "Blue", "Unanswered"])
        expect(transcriptMatches([message], query)).toMatchObject([{ messageId: "u1", count: 1 }]);
    for (const query of [requestID, "Answer to clarification"]) expect(transcriptMatches([message], query)).toEqual([]);
});

test("clarification search cache follows answer changes even when answer lengths stay the same", () => {
    const row = { ...single, answers: ["Blue"] };
    const message = structured([row]);
    expect(transcriptMatches([message], "blue")).toMatchObject([{ messageId: "u1", count: 1 }]);
    row.answers[0] = "Teal";
    expect(transcriptMatches([message], "blue")).toEqual([]);
    expect(transcriptMatches([message], "teal")).toMatchObject([{ messageId: "u1", count: 1 }]);
});

test("ordinary and malformed clarification messages still search their raw displayed text", () => {
    for (const message of [
        entry("An ordinary Answer to clarification question"),
        { ...entry(), parts: [...entry().parts, ...entry("attachment text").parts] },
        { ...entry(), info: { ...entry().info, role: "assistant" } } as MessageEntry,
    ])
        expect(transcriptMatches([message], "Answer to clarification")).toMatchObject([{ messageId: "u1", count: 1 }]);
});

test("a native clarification renders one question without protocol text", () => {
    expect(clarificationAnswer(structured([single]))).toEqual({
        items: [single],
        text: "Which color?\nBlue",
        preview: "Blue",
    });
});

test("multiple questions preserve multiselect boundaries, custom multiline text, and empty answers", () => {
    const result = clarificationAnswer(structured())!;
    expect(result).toEqual({
        items,
        text: "Which colors?\nBlue, Green, teal\n\nAny notes?\nInclude details.\n  Keep raw\n\ntext <unchanged>\r\nwith spaces  \n\nAnything else?\n",
        preview: "Blue, Green, teal,   Keep raw\n\ntext <unchanged>\r\nwith spaces  ",
    });
    expect(result.text).not.toContain(requestID);
    expect(result.preview).not.toContain(requestID);
    expect(result.text).not.toContain("Answer to clarification");
    expect(result.items[0].answers).toEqual(["Blue", "Green, teal"]);
});

test.each([{ answers: [] }, { answers: [""] }, { answers: ["", "  ", "\n"] }])(
    "empty answers are retained, not dropped or invented: %j",
    ({ answers }) => {
        const item = { header: "", question: "Optional?", answers };
        expect(clarificationAnswer(structured([item]))).toEqual({
            items: [item],
            text: `Optional?\n${answers.join(", ")}`,
            preview: answers.join(", "),
        });
    },
);

test("native clarification survives a JSON roundtrip without mutating its stored answers", () => {
    const persisted = JSON.stringify(structured());
    const restored: MessageEntry = JSON.parse(persisted);
    const before = clarificationAnswer(restored)!;
    expect(before).toEqual(clarificationAnswer(structured()));
    expect(JSON.stringify(restored)).toBe(persisted);
    expect(messageText(restored)).toContain("Answer: Blue, Green, teal");

    before.items[0].answers.push("Changed outside the message");
    before.items[1].answers[0] = "Replaced";
    before.items[0].question = "Changed question";
    before.items[0].header = "Changed header";
    before.items.pop();
    expect(JSON.stringify(restored)).toBe(persisted);
    expect(clarificationAnswer(restored)).toEqual(clarificationAnswer(structured()));
});

test.each(["native", "legacy"])("%s detection excludes assistant, multipart, and attachment messages", (format) => {
    const message = format === "native" ? structured() : entry();
    const part = message.parts[0];
    const file = {
        id: "f1",
        messageId: "u1",
        sessionId: "s1",
        type: "file",
        mime: "image/png",
        name: "image.png",
        url: "file:///image.png",
    } as const;
    const excluded = [
        { ...message, info: { ...message.info, role: "assistant" } } as MessageEntry,
        { ...message, parts: [part, { ...part, id: "p2" }] },
        { ...message, parts: [part, file] },
        { ...message, parts: [file, part] },
        { ...message, parts: [file] },
        { ...message, parts: [] },
        { ...message, parts: [{ ...part, type: "reasoning" }] } as MessageEntry,
    ];
    for (const candidate of excluded) expect(clarificationAnswer(candidate)).toBeUndefined();
    expect(clarificationAnswer(entry("Please keep this ordinary user message expanded."))).toBeUndefined();
});

test("an answer that carries held worker results along still renders as the answer", () => {
    const message = structured([single]);
    const rider = {
        id: "p0",
        messageId: "u1",
        sessionId: "s1",
        type: "task_result",
        taskId: "task",
        workerSessionId: "worker",
        description: "Survey",
        outcome: "replied",
        text: 'Background task "Survey" replied',
    } as const;
    expect(clarificationAnswer({ ...message, parts: [rider, ...message.parts] })).toEqual(clarificationAnswer(message));
});

test.each(["\n", "\r\n"])(
    "legacy que_ID protocol recognizes persisted replies with %j and preserves the entire body",
    (newline) => {
        const body = `${legacyBody}${newline}\nA custom answer?\nYes: keep this colon\n\nAnswer to clarification que_Embedded:\nDo not strip this\n  `;
        const message = entry(`Answer to clarification ${requestID}:${newline}${body}`);
        const persisted = JSON.stringify(message);
        expect(clarificationAnswer(JSON.parse(persisted))).toEqual({ items: [], text: body, preview: "" });
        expect(JSON.stringify(message)).toBe(persisted);
    },
);

test.each([
    "Answer to clarification que_X:\nQ?\nA",
    "Answer to clarification que_0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ:\nQ?\nA",
])("legacy IDs accept only the persisted alphanumeric identifier shape: %s", (text) => {
    expect(clarificationAnswer(entry(text))).toEqual({ items: [], text: "Q?\nA", preview: "" });
});

test.each([
    "Answer to clarification que_:\nQ?\nA",
    "Answer to clarification q_ABC:\nQ?\nA",
    "Answer to clarification que_A-B:\nQ?\nA",
    "Answer to clarification que_A_B:\nQ?\nA",
    "Answer to clarification que_ABC: Q?\nA",
    "Answer to clarification que_ABC:\rQ?\nA",
    "Answer to clarification que_ABC:\n",
    "Answer to clarification que_ABC: \nQ?\nA",
    "answer to clarification que_ABC:\nQ?\nA",
    " Answer to clarification que_ABC:\nQ?\nA",
    "Some prose\nAnswer to clarification que_ABC:\nQ?\nA",
    "```\nAnswer to clarification que_ABC:\nQ?\nA\n```",
])("legacy lookalikes remain ordinary raw messages: %s", (text) => {
    const message = entry(text);
    expect(clarificationAnswer(message)).toBeUndefined();
    expect(messageText(message)).toBe(text);
});

test("old and new clarification rows estimate 40px regardless of answer length or font size", async () => {
    const { estimatedTimelineRow } = await import("../src/ui/timeline-virtual");
    const long = "A long custom answer\n".repeat(100);
    for (const message of [
        entry(),
        structured(),
        entry(`Answer to clarification ${requestID}:\n${long}`),
        structured([{ ...single, answers: [long] }]),
    ]) {
        for (const fontSize of [13, 16, 24]) {
            expect(estimatedTimelineRow(message, fontSize)).toBe(40);
            expect(estimatedTimelineRow(message, fontSize, [...message.parts])).toBe(40);
        }
    }
});

test("normal estimates and explicit thinking/summary modes are unaffected", async () => {
    const { estimatedTimelineRow } = await import("../src/ui/timeline-virtual");
    expect(estimatedTimelineRow(entry("Short ordinary message"))).toBe(96);

    const long = entry(Array.from({ length: 41 }, () => "line").join("\n"));
    expect(estimatedTimelineRow(long)).toBe(915);
    expect(estimatedTimelineRow(long, 16)).toBe(1112);

    const message = structured();
    expect(estimatedTimelineRow(message, 13, message.parts, true)).toBe(32);
    expect(estimatedTimelineRow(message, 13, message.parts, false, true)).toBe(44);
    expect(estimatedTimelineRow(message, 13, entry("ordinary override").parts)).toBe(96);
    expect(estimatedTimelineRow(entry("ordinary original"), 13, message.parts)).toBe(40);
    for (const candidate of [
        { ...message, info: { ...message.info, role: "assistant" } } as MessageEntry,
        { ...message, parts: [...message.parts, ...entry("attachment text").parts] },
        {
            ...message,
            parts: [
                ...message.parts,
                {
                    id: "f1",
                    messageId: "u1",
                    sessionId: "s1",
                    type: "file",
                    mime: "image/png",
                    name: "image.png",
                    url: "file:///image.png",
                },
            ],
        } as MessageEntry,
    ])
        expect(estimatedTimelineRow(candidate)).toBeGreaterThanOrEqual(96);
});

test("clarification UI uses a closed native disclosure with full QAs and the standard actions row under it", async () => {
    const ts = await import("typescript");
    const source = await Bun.file("src/ui/message.tsx").text();
    const parsed = ts.createSourceFile("message.tsx", source, ts.ScriptTarget.Latest, true, ts.ScriptKind.TSX);
    const userBubble = parsed.statements.find(
        (node) => ts.isFunctionDeclaration(node) && node.name?.text === "UserBubble",
    )!;
    expect(userBubble).toBeDefined();
    const elements: TypeScript.JsxElement[] = [];
    function visit(node: TypeScript.Node) {
        if (ts.isJsxElement(node)) elements.push(node);
        ts.forEachChild(node, visit);
    }
    visit(userBubble);
    const branch = elements.find(
        (node) =>
            node.openingElement.tagName.getText(parsed) === "Show" &&
            node.openingElement.attributes.properties.some(
                (attr) =>
                    ts.isJsxAttribute(attr) &&
                    attr.name.getText(parsed) === "when" &&
                    attr.initializer?.getText(parsed) === "{clarification()}",
            ),
    )!;
    expect(branch).toBeDefined();
    const fallback = branch.openingElement.attributes.properties.find(
        (attr) => ts.isJsxAttribute(attr) && attr.name.getText(parsed) === "fallback",
    )!;
    expect(fallback.getText(parsed)).toContain("bg-surface");
    const actions = "<UserActions entry={props.entry} onRevert={revert} copy={text} />";
    expect(fallback.getText(parsed)).toContain(actions);

    // The answer folds in the shared NoteBox, labelled and previewed from the answer.
    elements.length = 0;
    branch.children.forEach(visit);
    const boxes = elements.filter((node) => node.openingElement.tagName.getText(parsed) === "NoteBox");
    expect(boxes).toHaveLength(1);
    expect(boxes[0].openingElement.getText(parsed)).toContain("label={noteLabel(answer())}");
    expect(boxes[0].openingElement.getText(parsed)).toContain("preview={answer().preview}");
    expect(source).toContain('return t("drift.question.answered")');

    // Only an unanswered question is left out of find; the box's own line is ignored inside NoteBox.
    const ignored = elements
        .flatMap((node) => [...node.openingElement.attributes.properties])
        .filter((attr) => ts.isJsxAttribute(attr) && attr.name.getText(parsed) === "data-find-ignore");
    expect(ignored.map((attr) => attr.getText(parsed))).toEqual([
        'data-find-ignore={item.answers.length ? undefined : ""}',
    ]);
    expect(fallback.getText(parsed)).not.toContain("data-find-ignore");

    // NoteBox is a closed native disclosure whose summary find skips.
    const box = await Bun.file("src/ui/note-box.tsx").text();
    expect(box).toContain("<details");
    expect(box).not.toMatch(/<details[^>]*\sopen\b/);
    expect(box).toMatch(/<summary\s+data-find-ignore/);

    const expanded = boxes[0].children.map((node) => node.getText(parsed)).join("\n");
    expect(expanded).toContain("<For each={answer().items}>");
    expect(expanded).toContain("{item.question}");
    expect(expanded).toContain('item.answers.join(", ")');
    expect(expanded).toContain('t("drift.question.unanswered")');
    expect(expanded).toContain("{answer().body ?? answer().text}");
    expect(expanded).toContain("whitespace-pre-wrap");
    expect(expanded).not.toMatch(/\btruncate\b|line-clamp|max-h-|\.slice\(/);

    // The answer's actions are the same row every user message has, stacked under it rather than beside it.
    const special = branch.children.map((node) => node.getText(parsed)).join("\n");
    expect(special).toContain(actions);
    expect(special).toContain("flex-col items-end");
    expect(special).not.toMatch(/bg-surface|<Markdown|<AssistantFlow|<button/);
    const row = parsed.statements.find((node) => ts.isFunctionDeclaration(node) && node.name?.text === "UserActions")!;
    expect(row.getText(parsed)).toContain('title={t("drift.message.copy")}');
    expect(row.getText(parsed)).toContain("navigator.clipboard.writeText(props.copy())");
    expect(row.getText(parsed)).toContain('t("drift.message.revertHere")');
    expect(row.getText(parsed)).toContain("props.onRevert(event.shiftKey)");
    expect(row.getText(parsed)).toContain("group-focus-within:opacity-100");
    expect(row.getText(parsed)).toMatch(/\bmodel\(\)[^]*\btime\(\)/);
    expect(userBubble.getText(parsed)).toContain("clarification()?.text ?? messageText(props.entry)");
    expect(userBubble.getText(parsed)).toContainCode("engine.actions.revert(info().sessionId, info().id, keepFiles)");
    expect(userBubble.getText(parsed)).toContain("if (clarification()) restored.text = text()");
});

test("an answer stays an answer when an instructions change rides in the same message", () => {
    const answer = structured([single]);
    const update = { id: "p0", messageId: "u1", sessionId: "s1", type: "instruction_update", generation: "g2" };
    const message = { ...answer, parts: [update, ...answer.parts] } as unknown as MessageEntry;

    expect(clarificationAnswer(message)?.preview).toBe("Blue");
});

test("a worker's result riding on a nudge is not the message's own part", () => {
    const base = { messageId: "u1", sessionId: "s1" };
    const result = {
        ...base,
        id: "p1",
        type: "task_result" as const,
        taskId: "tsk_1",
        description: "Scout",
        outcome: "replied",
        text: "found it",
        workerSessionId: "ses_w",
    };
    const nudge = { ...base, id: "p2", type: "nudge" as const, text: "Keep busy: 9 of the 10" };

    expect(ownParts({ ...entry(), parts: [result, nudge] }).map((part) => part.type)).toEqual(["nudge"]);
});
