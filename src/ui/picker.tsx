import { createEffect, createMemo, createSignal, For, on, onCleanup, onMount, Show, untrack, type JSX } from "solid-js";
import { createMediaQuery, smallScreenQuery, touchInput } from "../state/screen";
import { onKeybind, withShortcut, type KeybindAction } from "../state/keybinds";
import { activateModal, closeOnBackdropPointerDown } from "./modal";
import { IconCheck, IconSliders, IconX } from "./icons";
import { createDismissOnOutside } from "./dismiss";
import { fixedMenuPosition } from "../state/zoom";
import { Portal } from "solid-js/web";
import { t } from "../state/i18n";

export type PickerItem = {
    id: string;
    label: string;
    hint?: string;
    detail?: string;
    group?: string;
    providerID?: string;
    family?: string;
    releaseDate?: string;
    /** A CSS font list the label is shown in, so a font picker shows each font as it looks. */
    font?: string;
    icon?: JSX.Element;
};

export function Picker(props: {
    items: PickerItem[];
    selected?: string;
    label: string;
    icon?: JSX.Element;
    fallbackLabel?: string;
    /** A shorter trigger label for a phone's one-row composer; the list still shows full names. */
    compactLabel?: string;
    onManage?: () => void;
    floating?: boolean;
    bordered?: boolean;
    chevronAtEnd?: boolean;
    placement?: "above" | "below";
    width?: string;
    /** Several items can be on at once: picking one toggles it, and the list stays open. */
    checked?: string[];
    /** Below the list: a setting that belongs with the choice, such as Ultra beside the thinking level. */
    footer?: JSX.Element;
    /** The shortcut that opens or closes this list from anywhere. */
    keybind?: KeybindAction;
    onPick: (id: string) => void;
    disabled?: boolean;
    title?: string;
}) {
    const [open, setOpen] = createSignal(false);
    const [query, setQuery] = createSignal("");
    const [cursor, setCursor] = createSignal(0);
    const narrow = createMediaQuery(smallScreenQuery);
    let root!: HTMLDivElement;
    let input!: HTMLInputElement;
    let panel!: HTMLDivElement;
    const [position, setPosition] = createSignal({ left: 0, top: 0 });

    const filtered = createMemo(() => {
        const needle = query().toLowerCase();

        return props.items.filter(
            (item) =>
                item.label.toLowerCase().includes(needle) ||
                item.id.toLowerCase().includes(needle) ||
                item.detail?.toLowerCase().includes(needle) ||
                item.group?.toLowerCase().includes(needle),
        );
    });

    onMount(() => {
        const action = props.keybind;
        if (action) onCleanup(onKeybind(action, () => setOpen(!untrack(open))));
    });

    // Focus goes back where it was, the composer when a shortcut opened the list, unless a click moved it on.
    let returnFocus: HTMLElement | undefined;
    createEffect(
        on(open, (now, before) => {
            if (now) {
                returnFocus = document.activeElement instanceof HTMLElement ? document.activeElement : undefined;
                return;
            }
            if (!before || !returnFocus?.isConnected) return;
            const target = returnFocus;
            queueMicrotask(() => {
                if (document.activeElement === document.body || !document.activeElement)
                    target.focus({ preventScroll: true });
            });
        }),
    );

    createEffect(() => {
        if (!open() || !panel) return;
        panel.querySelector(`[data-picker-index="${cursor()}"]`)?.scrollIntoView({ block: "nearest" });
    });

    createEffect(() => {
        if (!open()) return;

        setQuery("");
        setCursor(Math.max(0, untrack(filtered).findIndex(isOn)));
        if (props.floating && !narrow()) {
            const rect = root.getBoundingClientRect();
            const width = 288;
            const height = 336;
            const y = props.placement === "below" ? rect.bottom + 8 : rect.top - height - 8;
            const next = fixedMenuPosition(rect.left, y, width, height);
            setPosition({ left: next.left, top: next.top });
        }
        if (!touchInput()) queueMicrotask(() => input?.focus());
    });

    createEffect(() => {
        if (open() && narrow()) onCleanup(activateModal(panel, () => setOpen(false)));
    });

    createDismissOnOutside({
        // Portal panels count as inside for dismissal; only floating panels need to close on resize.
        enabled: () => open() && !narrow(),
        inside: () => [root, panel],
        onDismiss: () => setOpen(false),
        resize: untrack(() => props.floating),
    });

    const selectedLabel = () => {
        const selected = props.items.find((item) => item.id === props.selected);

        return selected?.label ?? props.fallbackLabel ?? t("common.default");
    };

    const isOn = (item: PickerItem) => (props.checked ? props.checked.includes(item.id) : item.id === props.selected);

    const pick = (id: string) => {
        props.onPick(id);
        if (!props.checked) setOpen(false);
    };

    const onKey = (event: KeyboardEvent) => {
        if (event.isComposing) return;
        if (event.key === "Escape") setOpen(false);
        if (event.key === "ArrowDown") setCursor(Math.min(cursor() + 1, filtered().length - 1));
        if (event.key === "ArrowUp") setCursor(Math.max(cursor() - 1, 0));
        if (event.key === "Enter" && filtered()[cursor()]) pick(filtered()[cursor()].id);
        if (["Escape", "ArrowDown", "ArrowUp", "Enter"].includes(event.key)) event.preventDefault();
    };

    const menu = () => (
        <div
            ref={panel}
            data-wheel-lock
            class="picker-panel pop-in z-50 w-72 overflow-hidden rounded-lg border border-edge bg-overlay shadow-xl shadow-black/30"
            role={narrow() ? "dialog" : undefined}
            aria-modal={narrow() ? true : undefined}
            aria-label={props.label}
            tabIndex={-1}
            classList={{
                fixed: !!props.floating && !narrow(),
                "absolute bottom-full left-0 mb-2": !props.floating && !narrow(),
            }}
            style={
                props.floating && !narrow() ? { left: `${position().left}px`, top: `${position().top}px` } : undefined
            }
        >
            <Show when={narrow()}>
                <div class="picker-sheet-heading">
                    <span>{props.label}</span>
                    <button
                        aria-label={t("common.close")}
                        class="flex size-11 items-center justify-center rounded-md text-ink-muted hover:bg-raised"
                        onClick={() => setOpen(false)}
                    >
                        <IconX />
                    </button>
                </div>
            </Show>
            <div class="flex items-center border-b border-edge">
                <input
                    ref={input}
                    class="min-w-0 flex-1 bg-transparent px-3 py-2 text-sm outline-none placeholder:text-ink-faint"
                    placeholder={t("common.search.placeholder")}
                    aria-label={t("common.search.placeholder")}
                    inputMode="search"
                    value={query()}
                    onInput={(event) => {
                        setQuery(event.currentTarget.value);
                        setCursor(0);
                    }}
                    onKeyDown={onKey}
                />
                <Show when={props.onManage}>
                    <button
                        title={t("dialog.model.manage")}
                        class="mr-1 flex size-7 shrink-0 items-center justify-center rounded-md text-ink-faint transition-colors hover:bg-raised hover:text-ink"
                        onClick={() => {
                            setOpen(false);
                            props.onManage?.();
                        }}
                    >
                        <IconSliders class="size-4" />
                    </button>
                </Show>
            </div>
            <div class="picker-list max-h-72 overflow-y-auto py-1">
                <For each={filtered()}>
                    {(item, index) => (
                        <>
                            <Show when={item.group && item.group !== filtered()[index() - 1]?.group}>
                                <div class="px-3 pt-3 pb-1 text-xs font-medium text-ink-faint first:pt-1.5">
                                    {item.group}
                                </div>
                            </Show>
                            <button
                                data-picker-index={index()}
                                class="flex w-full items-center px-3 py-1.5 text-left text-sm transition-colors"
                                classList={{
                                    "bg-raised text-ink": index() === cursor(),
                                    "text-ink-muted": index() !== cursor(),
                                    "text-accent": isOn(item),
                                }}
                                title={item.hint}
                                aria-pressed={isOn(item)}
                                onMouseEnter={() => setCursor(index())}
                                onClick={() => pick(item.id)}
                            >
                                <Show when={item.icon}>
                                    <span class="mr-2 flex size-5 shrink-0 items-center justify-center">
                                        {item.icon}
                                    </span>
                                </Show>
                                <span class="min-w-0 flex-1">
                                    <span class="block truncate" style={{ "font-family": item.font }}>
                                        {item.label}
                                    </span>
                                    <Show when={item.detail}>
                                        <span class="block truncate text-[length:calc(0.68rem*var(--ui-text-scale,1))] text-ink-faint">
                                            {item.detail}
                                        </span>
                                    </Show>
                                </span>
                                <Show when={props.checked && isOn(item)}>
                                    <IconCheck class="ml-2 size-3.5 shrink-0" />
                                </Show>
                            </button>
                        </>
                    )}
                </For>
                <Show when={filtered().length === 0}>
                    <div class="px-3 py-2 text-sm text-ink-faint">{t("prompt.popover.emptyResults")}</div>
                </Show>
            </div>
            <Show when={props.footer}>
                <div class="border-t border-edge py-1">{props.footer}</div>
            </Show>
        </div>
    );

    return (
        <div ref={root} class="picker-control relative">
            <button
                class="picker-trigger flex items-center gap-1.5 rounded-md px-2 py-1 text-xs font-medium text-ink-muted transition-colors hover:bg-raised hover:text-ink"
                classList={{ "border border-edge bg-raised hover:border-edge-strong": !!props.bordered }}
                style={{ width: props.width }}
                title={props.title ?? (props.keybind ? withShortcut(props.label, props.keybind) : props.label)}
                aria-label={`${props.label}: ${selectedLabel()}`}
                aria-expanded={open()}
                aria-haspopup={narrow() ? "dialog" : undefined}
                disabled={props.disabled}
                onClick={() => setOpen(!open())}
            >
                {props.icon}
                <span
                    class="picker-label min-w-0 max-w-40 truncate"
                    classList={{ "flex-1": !!props.chevronAtEnd, "picker-label-full": !!props.compactLabel }}
                    style={{ "font-family": props.items.find((item) => item.id === props.selected)?.font }}
                >
                    {selectedLabel()}
                </span>
                <Show when={props.compactLabel}>
                    <span class="picker-label picker-label-compact min-w-0 truncate">{props.compactLabel}</span>
                </Show>
                <svg
                    class="picker-chevron size-2.5 shrink-0 text-ink-faint"
                    style={{ "margin-inline-start": props.chevronAtEnd ? "auto" : undefined }}
                    viewBox="0 0 16 16"
                    fill="none"
                    stroke="currentColor"
                    stroke-width="2"
                >
                    <path d="M4 6l4 4 4-4" />
                </svg>
            </button>
            <Show when={open()}>
                <Show
                    when={narrow()}
                    fallback={
                        <Show when={props.floating} fallback={menu()}>
                            <Portal>{menu()}</Portal>
                        </Show>
                    }
                >
                    <Portal>
                        <div
                            data-modal-layer
                            class="picker-sheet-layer fixed inset-0"
                            onPointerDown={(event) => closeOnBackdropPointerDown(event, () => setOpen(false), panel)}
                        >
                            {menu()}
                        </div>
                    </Portal>
                </Show>
            </Show>
        </div>
    );
}
