import { filePreviewLimits, filePreviewMime, filePreviewType } from "../file-preview-types";
import { classifyMarkdownLink } from "./markdown-links";
import { readFilePreview } from "../file-preview";
import { openLightbox } from "./lightbox";
import { t } from "../state/i18n";

export const markdownImageAttribute = "data-document-image";

type CachedMarkdownImage = { url?: string; blob?: Blob; error?: string; shared?: boolean };
type SharedImageEntry = { url: string; blob: Blob; bytes: number };

/** Bounded LRU cache of blob URLs shared across virtual-scroll remounts in chat transcripts. */
export class MarkdownImageCache {
    private entries = new Map<string, SharedImageEntry>();
    private total = 0;

    constructor(private limit = 48 * 1024 * 1024) {}

    get size() {
        return this.total;
    }

    get(key: string) {
        const entry = this.entries.get(key);
        if (!entry) return undefined;

        this.entries.delete(key);
        this.entries.set(key, entry);
        return entry;
    }

    set(key: string, blob: Blob, url: string) {
        const bytes = blob.size;
        if (bytes > this.limit) return false;

        const existing = this.entries.get(key);
        if (existing) {
            this.total -= existing.bytes;
            this.entries.delete(key);
            if (existing.url !== url) URL.revokeObjectURL(existing.url);
        }

        this.entries.set(key, { url, blob, bytes });
        this.total += bytes;
        while (this.total > this.limit && this.entries.size > 1) {
            const oldest = this.entries.entries().next().value;
            if (!oldest) break;
            const [oldestKey, oldestEntry] = oldest;
            this.entries.delete(oldestKey);
            this.total -= oldestEntry.bytes;
            URL.revokeObjectURL(oldestEntry.url);
        }
        return true;
    }

    clear() {
        for (const entry of this.entries.values()) URL.revokeObjectURL(entry.url);
        this.entries.clear();
        this.total = 0;
    }
}

export function observeMarkdownImages(
    root: HTMLElement,
    input: {
        parent?: string;
        directory?: string;
        enabled: boolean;
        hash?: string;
        interactive?: boolean;
        cache?: MarkdownImageCache;
        cacheScope?: string;
    },
): () => void {
    const { parent, directory, enabled } = input;
    const shared = input.cache;
    const cacheScope = input.cacheScope ?? "";
    const hash = input.hash?.replace(/^#/, "");
    let disposed = false;
    let running = false;
    let pending = false;
    let scrolled = false;
    let remaining = 20 * 1024 ** 2;
    const seen = new WeakSet<HTMLImageElement>();
    const cache = new Map<string, CachedMarkdownImage>();
    const urls = new Map<HTMLImageElement, string>();
    const controls = new Map<HTMLImageElement, (string | null)[]>();
    const controlAttributes = ["role", "tabindex", "class"];
    let aligning = !!hash;
    let alignmentFrame: number | undefined;
    let framesLeft = 0;
    let alignmentBudget = 24;
    const ownerDocument = root.ownerDocument;
    const interactionEvents = ["wheel", "touchstart", "pointerdown", "keydown", "click"] as const;

    function imageSource(image: HTMLImageElement) {
        const url = image.getAttribute("src") ?? "";
        const cached = [...cache.values()].find((item) => item.url === url && !item.error);
        if (cached?.blob) return { url, blob: cached.blob };
        if (
            !image.getAttribute(markdownImageAttribute) &&
            (classifyMarkdownLink(url).kind === "external" || /^data:image\//i.test(url))
        )
            return { url };
    }

    function restoreControl(image: HTMLImageElement) {
        controls.get(image)?.forEach((value, index) => {
            if (value === null) image.removeAttribute(controlAttributes[index]);
            else image.setAttribute(controlAttributes[index], value);
        });
        controls.delete(image);
    }

    function decorate(image: HTMLImageElement) {
        if (input.interactive === false) return;
        if (controls.has(image) || image.closest("a[href],button") || !imageSource(image)) return;
        controls.set(
            image,
            controlAttributes.map((name) => image.getAttribute(name)),
        );
        image.setAttribute("role", "button");
        image.setAttribute("tabindex", "0");
        image.setAttribute(
            "class",
            `${image.getAttribute("class") ?? ""} cursor-zoom-in focus-visible:outline-2 focus-visible:outline-accent`,
        );
    }

    function activateImage(event: MouseEvent | KeyboardEvent) {
        if (!imageActivationKey(event)) return;
        const image = (event.target as Element | null)?.closest<HTMLImageElement>("img");
        if (
            !image ||
            !root.contains(image) ||
            !controls.has(image) ||
            image.closest("a[href],button") ||
            !image.complete ||
            !image.naturalWidth
        )
            return;
        const source = imageSource(image);
        if (!source) return;
        event.preventDefault();
        event.stopPropagation();
        image.focus({ preventScroll: true });
        // The lightbox owns a separate URL so transcript cleanup cannot invalidate its image.
        openLightbox({ ...source, filename: image.getAttribute("alt") || undefined, mime: source.blob?.type });
    }

    root.addEventListener("click", activateImage);
    root.addEventListener("keydown", activateImage);

    function stopAlignment() {
        aligning = false;
        if (alignmentFrame !== undefined) cancelAnimationFrame(alignmentFrame);
        alignmentFrame = undefined;
    }

    function alignHash() {
        if (disposed || !aligning) return;
        const target = [...root.querySelectorAll<HTMLElement>("[id]")].find((element) => element.id === hash);
        if (target) {
            scrolled = true;
            target.scrollIntoView({ block: "start", behavior: "instant" });
        }
    }

    function settleAlignment() {
        if (disposed || !aligning || alignmentBudget <= 0) return;
        framesLeft = 2;
        if (alignmentFrame !== undefined) return;
        const tick = () => {
            alignmentFrame = undefined;
            if (disposed || !aligning || alignmentBudget <= 0) return;
            alignHash();
            alignmentBudget--;
            if (--framesLeft > 0 && alignmentBudget > 0) alignmentFrame = requestAnimationFrame(tick);
        };
        alignmentFrame = requestAnimationFrame(tick);
    }

    // Capture input on the owning document, including the enclosing scroller and its scrollbar.
    // Do not listen for scroll: our own alignment and browser scroll anchoring also emit it.
    if (hash)
        for (const type of interactionEvents)
            ownerDocument.addEventListener(type, stopAlignment, { capture: true, passive: true });

    function refreshImages() {
        if (!scrolled) alignHash();
        for (const [image] of controls) if (!root.contains(image)) restoreControl(image);
        for (const image of root.querySelectorAll<HTMLImageElement>("img")) decorate(image);
        for (const [image] of urls) {
            if (root.contains(image)) continue;
            image.onload = null;
            image.onerror = null;
            image.removeAttribute("src");
            urls.delete(image);
        }
    }

    function localImagePath(image: HTMLImageElement) {
        const raw = image.getAttribute(markdownImageAttribute) ?? "";
        const link = classifyMarkdownLink(raw, parent);
        if (
            !enabled ||
            !parent ||
            !directory ||
            link.kind !== "file" ||
            link.path.startsWith("//") ||
            filePreviewType(link.path) !== "image"
        ) {
            image.title = t("drift.markdown.image.disabled");
            return;
        }

        return link.path;
    }

    function reserveImage(path: string, image: HTMLImageElement) {
        // Reserve the reader's worst-case allocation once per path, including failed reads.
        if (cache.size >= 12 || remaining < filePreviewLimits.image) {
            image.title = t("drift.markdown.image.limit");
            return;
        }
        const cached: CachedMarkdownImage = {};
        cache.set(path, cached);
        remaining -= filePreviewLimits.image;

        return cached;
    }

    function storeImage(
        path: string,
        cached: CachedMarkdownImage,
        result: Awaited<ReturnType<typeof readFilePreview>>,
    ) {
        if (result.kind !== "image" || result.bytes.byteLength > filePreviewLimits.image)
            throw new Error("Unsupported image preview");

        remaining += filePreviewLimits.image - result.bytes.byteLength;
        // Keep bounded URLs across DOM replacement. SVG is only used in image context.
        cached.blob = new Blob([result.bytes], { type: filePreviewMime(path) });
        cached.url = URL.createObjectURL(cached.blob);
        if (shared?.set(`${cacheScope}\0${path}`, cached.blob, cached.url)) cached.shared = true;
    }

    function sharedHit(path: string) {
        const hit = shared?.get(`${cacheScope}\0${path}`);
        if (!hit) return undefined;
        const entry: CachedMarkdownImage = { url: hit.url, blob: hit.blob, shared: true };
        cache.set(path, entry);
        return entry;
    }

    function publishImage(image: HTMLImageElement, cached: CachedMarkdownImage) {
        if (!root.contains(image)) return;
        if (cached.error) {
            image.title = cached.error;
            return;
        }

        const url = cached.url!;
        urls.set(image, url);
        image.decoding = "async";
        // The read only supplies bytes. Wait for the image's actual load before re-aligning.
        image.onload = () => {
            if (disposed || urls.get(image) !== url || !root.contains(image)) return;
            image.onload = null;
            settleAlignment();
        };
        image.onerror = () => {
            if (disposed || urls.get(image) !== url || !root.contains(image)) return;
            image.onload = null;
            image.onerror = null;
            image.removeAttribute("src");
            image.title = cached.error = t("drift.markdown.image.failed");
            urls.delete(image);
            restoreControl(image);
            settleAlignment();
        };
        image.src = url;
        decorate(image);
    }

    function applySharedCache() {
        if (!shared || !enabled || !parent || !directory) return;
        for (const image of root.querySelectorAll<HTMLImageElement>(`img[${markdownImageAttribute}]`)) {
            if (seen.has(image) || !root.contains(image)) continue;
            const path = localImagePath(image);
            if (!path) continue;
            const cached = cache.get(path) ?? sharedHit(path);
            if (!cached) continue;
            seen.add(image);
            publishImage(image, cached);
        }
    }

    async function update() {
        if (disposed) return;
        refreshImages();
        if (running) {
            pending = true;
            return;
        }
        running = true;
        try {
            for (const image of root.querySelectorAll<HTMLImageElement>(`img[${markdownImageAttribute}]`)) {
                if (disposed) return;
                if (seen.has(image) || !root.contains(image)) continue;
                seen.add(image);
                const path = localImagePath(image);
                if (!path) continue;

                let cached = cache.get(path) ?? sharedHit(path);
                if (!cached) {
                    cached = reserveImage(path, image);
                    if (!cached) continue;

                    try {
                        const result = await readFilePreview({ path, directory: directory! });
                        if (disposed) return;
                        storeImage(path, cached, result);
                    } catch {
                        cached.error = t("drift.markdown.image.unreadable");
                    }
                }
                if (disposed) return;
                publishImage(image, cached);
            }
        } finally {
            running = false;
            if (pending) {
                pending = false;
                queueMicrotask(() => {
                    void update();
                });
            }
        }
    }

    // Only child replacement matters. Our src/title changes must not trigger new reads.
    const observer = new MutationObserver(() => {
        void update();
    });
    observer.observe(root, { childList: true, subtree: true });
    applySharedCache();
    queueMicrotask(() => {
        void update();
    });
    return () => {
        disposed = true;
        stopAlignment();
        if (hash) for (const type of interactionEvents) ownerDocument.removeEventListener(type, stopAlignment, true);
        observer.disconnect();
        root.removeEventListener("click", activateImage);
        root.removeEventListener("keydown", activateImage);
        for (const [image] of controls) restoreControl(image);
        for (const [image] of urls) {
            image.onload = null;
            image.onerror = null;
            image.removeAttribute("src");
        }
        urls.clear();
        for (const entry of cache.values()) if (entry.url && !entry.shared) URL.revokeObjectURL(entry.url);
        cache.clear();
    };
}

function imageActivationKey(event: MouseEvent | KeyboardEvent) {
    if (event.defaultPrevented || event.ctrlKey || event.metaKey || event.altKey || event.shiftKey) return false;
    if (event.type === "click") return (event as MouseEvent).button === 0;

    const key = event as KeyboardEvent;
    return !key.repeat && ["Enter", " "].includes(key.key);
}
