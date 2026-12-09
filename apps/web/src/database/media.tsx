import { For, Show, createResource, createSignal } from "solid-js";
import { Button, Icon, Popover, PopoverContent, PopoverTrigger, toast } from "@algorisys/zen-ui-solid";
import type { FileHandler } from "@doctree/block-editor-core";
import type { CellValue, FieldInfo } from "@doctree/model";

const srcsOf = (v: CellValue): string[] => (Array.isArray(v) ? v.filter((x): x is string => typeof x === "string") : []);

/** One picture, loaded through the workspace's files (which may fetch it). */
export function Thumb(props: { files: FileHandler; src: string; class: string }) {
  const [url] = createResource(
    () => props.src,
    async (src) => (props.files.resolve ? await props.files.resolve(src) : src),
  );
  return (
    <Show when={url()} fallback={<span class={`${props.class} dt-thumb-empty`} />}>
      <img class={props.class} src={url()} alt="" loading="lazy" />
    </Show>
  );
}

/** Pictures in a cell: thumbnails, and a popover to add and remove them. */
export function MediaCell(props: {
  files: FileHandler;
  field: FieldInfo;
  value: CellValue;
  readOnly: boolean;
  onChange(value: string[] | null): void;
  /** Kept by the grid: the table remounts cells when its data changes. */
  isOpen: boolean;
  onOpenChange(open: boolean): void;
}) {
  const srcs = () => srcsOf(props.value);
  const [uploading, setUploading] = createSignal(0);
  let input: HTMLInputElement | undefined;
  const add = async (files: File[]) => {
    setUploading((n) => n + files.length);
    const added: string[] = [];
    for (const file of files) {
      try {
        added.push((await props.files.upload(file)).src);
      } catch (e) {
        toast.error(`Could not add ${file.name}: ${(e as Error).message}`);
      } finally {
        setUploading((n) => n - 1);
      }
    }
    // Read the cell again: it may have changed while uploading.
    if (added.length) props.onChange([...srcs(), ...added]);
  };
  const remove = (i: number) => {
    const next = srcs().filter((_, k) => k !== i);
    props.onChange(next.length ? next : null);
  };
  const thumbs = () => (
    <span class="dt-media-thumbs">
      <For each={srcs().slice(0, 4)}>{(src) => <Thumb files={props.files} src={src} class="dt-media-thumb" />}</For>
      <Show when={srcs().length > 4}>
        <span class="dt-small dt-muted">+{srcs().length - 4}</span>
      </Show>
    </span>
  );
  return (
    <Show when={!props.readOnly} fallback={thumbs()}>
      <Popover open={props.isOpen} onOpenChange={props.onOpenChange} placement="bottom-start">
        <PopoverTrigger class="dt-cell-button" aria-label={`${props.field.name}: edit pictures`}>
          {thumbs()}
        </PopoverTrigger>
        <PopoverContent class="dt-option-picker dt-media">
          <div class="dt-media-grid">
            <For each={srcs()}>
              {(src, i) => (
                <figure class="dt-media-item">
                  <Thumb files={props.files} src={src} class="dt-media-big" />
                  <button type="button" class="dt-media-remove" aria-label="Remove picture" onClick={() => remove(i())}>
                    <Icon name="x" size={12} />
                  </button>
                </figure>
              )}
            </For>
          </div>
          <input
            ref={input}
            type="file"
            multiple
            hidden
            accept={props.files.accept ?? "image/*"}
            onChange={(e) => {
              const files = [...(e.currentTarget.files ?? [])];
              e.currentTarget.value = "";
              if (files.length) void add(files);
            }}
          />
          <Button size="sm" variant="ghost" class="dt-media-add" disabled={uploading() > 0} onClick={() => input?.click()}>
            <Icon name="upload" size={14} /> {uploading() ? `Adding ${uploading()}…` : "Add pictures"}
          </Button>
        </PopoverContent>
      </Popover>
    </Show>
  );
}
