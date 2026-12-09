import { For, Show, createResource, createSignal } from "solid-js";
import {
  Button,
  Dialog,
  DialogContent,
  DialogDescription,
  DialogHeader,
  DialogTitle,
  Icon,
  Input,
  Label,
  NativeSelect,
  Popover,
  PopoverContent,
  PopoverTrigger,
  toast,
} from "@algorisys/zen-ui-solid";
import { ApiError, type NewReminder, type Reminder } from "../api";
import type { Workspace } from "../workspace";

/** The browser's time zone: dates in cells are read in it. */
const timeZone = () => Intl.DateTimeFormat().resolvedOptions().timeZone || "UTC";

const fail = (e: unknown) => toast.error(e instanceof ApiError ? e.message : "Could not reach the server.");

/** Your reminders about a page or row, kept fresh by `refetch`. Cloud workspaces only. */
function useReminders(ws: Workspace, oid: () => string | null) {
  const [list, { refetch }] = createResource(
    () => (ws.session ? oid() : null),
    (id) => ws.session!.reminders(ws.id, id).catch(() => [] as Reminder[]),
  );
  const add = async (r: NewReminder) => {
    try {
      await ws.session!.createReminder(ws.id, r);
      await refetch();
      return true;
    } catch (e) {
      fail(e);
      return false;
    }
  };
  const remove = async (id: string) => {
    try {
      await ws.session!.deleteReminder(ws.id, id);
      await refetch();
    } catch (e) {
      fail(e);
    }
  };
  return { list, add, remove, refetch };
}

const when = (iso: string) => new Date(iso).toLocaleString(undefined, { dateStyle: "medium", timeStyle: "short" });
const hhmm = (minute: number) => `${String(Math.floor(minute / 60)).padStart(2, "0")}:${String(minute % 60).padStart(2, "0")}`;

/** "On the day", "1 day before", … */
function beforeText(minutes: number): string {
  if (minutes === 0) return "On the day";
  if (minutes % (7 * 1440) === 0) return `${minutes / (7 * 1440)} week${minutes === 7 * 1440 ? "" : "s"} before`;
  if (minutes % 1440 === 0) return `${minutes / 1440} day${minutes === 1440 ? "" : "s"} before`;
  return `${minutes} minutes before`;
}

/** What a reminder says about itself, in a list. */
function ReminderLine(props: { r: Reminder; onRemove(): void }) {
  const r = () => props.r;
  return (
    <li class="dt-reminder">
      <span class="dt-reminder-text">
        <Show when={r().field_id} fallback={<>{r().remind_at ? when(r().remind_at!) : "No time"}</>}>
          {beforeText(r().before_minutes)}, {hhmm(r().at_minute)}
        </Show>
        <span class="dt-muted dt-small">
          {r().fired_at
            ? ` · sent ${when(r().fired_at!)}`
            : r().field_id
              ? r().remind_at
                ? ` · ${when(r().remind_at!)}`
                : " · waiting for a date"
              : ""}
        </span>
        <Show when={r().note}>
          <span class="dt-muted dt-small dt-reminder-note">{r().note}</span>
        </Show>
      </span>
      <button type="button" class="dt-icon-btn" aria-label="Delete this reminder" onClick={() => props.onRemove()}>
        <Icon name="x" size={13} />
      </button>
    </li>
  );
}

const BEFORE = [0, 1440, 2 * 1440, 7 * 1440];

/** A bell beside a row's date: reminders that follow the date. */
export function DateReminder(props: { ws: Workspace; databaseId: string; rowId: string; fieldId: string; fieldName: string }) {
  const { list, add, remove, refetch } = useReminders(props.ws, () => props.rowId);
  const mine = () => (list() ?? []).filter((r) => r.field_id === props.fieldId);
  const waiting = () => mine().some((r) => !r.fired_at);
  const [open, setOpen] = createSignal(false);
  const [before, setBefore] = createSignal(1440);
  const [time, setTime] = createSignal("09:00");
  const create = async () => {
    const [h, m] = time().split(":").map(Number);
    await add({
      oid: props.rowId,
      database_id: props.databaseId,
      field_id: props.fieldId,
      before_minutes: before(),
      at_minute: (h ?? 9) * 60 + (m ?? 0),
      time_zone: timeZone(),
    });
  };
  return (
    <Show when={props.ws.session}>
      <Popover
        open={open()}
        onOpenChange={(o) => {
          setOpen(o);
          // The server moves reminders when the date changes (on any device): look again.
          if (o) void refetch();
        }}
        placement="bottom-end"
      >
        <PopoverTrigger
          class="dt-icon-btn dt-reminder-bell"
          data-on={waiting() ? "" : undefined}
          aria-label={`${props.fieldName}: reminders${waiting() ? " (set)" : ""}`}
          title="Remind me"
        >
          <Icon name="bell" size={13} />
        </PopoverTrigger>
        <PopoverContent class="dt-option-picker dt-reminder-picker">
          <p class="dt-small dt-muted">Remind me about this row. The reminder follows "{props.fieldName}" if it changes.</p>
          <Show when={mine().length > 0}>
            <ul class="dt-reminders">
              <For each={mine()}>{(r) => <ReminderLine r={r} onRemove={() => void remove(r.id)} />}</For>
            </ul>
          </Show>
          <div class="dt-reminder-form">
            <NativeSelect aria-label="When" value={String(before())} onChange={(e) => setBefore(Number(e.currentTarget.value))}>
              <For each={BEFORE}>{(b) => <option value={b}>{beforeText(b)}</option>}</For>
            </NativeSelect>
            <Input type="time" aria-label="At" value={time()} onInput={(e) => setTime(e.currentTarget.value || "09:00")} />
            <Button size="sm" onClick={() => void create()}>
              Add
            </Button>
          </div>
        </PopoverContent>
      </Popover>
    </Show>
  );
}

/** A local `YYYY-MM-DDTHH:MM` for a datetime input. */
const localInput = (d: Date) =>
  `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, "0")}-${String(d.getDate()).padStart(2, "0")}T${String(d.getHours()).padStart(2, "0")}:${String(d.getMinutes()).padStart(2, "0")}`;

/** "Remind me…" for a page: at a time, with a note. */
export function PageReminderDialog(props: { ws: Workspace; pageId: string; open: boolean; onOpenChange(open: boolean): void }) {
  const { list, add, remove } = useReminders(props.ws, () => (props.open ? props.pageId : null));
  const tomorrow = () => {
    const d = new Date();
    d.setDate(d.getDate() + 1);
    d.setHours(9, 0, 0, 0);
    return localInput(d);
  };
  const [at, setAt] = createSignal(tomorrow());
  const [note, setNote] = createSignal("");
  const create = async (e: SubmitEvent) => {
    e.preventDefault();
    const t = new Date(at());
    if (Number.isNaN(t.getTime())) return toast.error("Pick a date and time.");
    if (await add({ oid: props.pageId, remind_at: t.toISOString(), note: note().trim(), time_zone: timeZone() })) {
      setNote("");
      toast.success(`You will be reminded ${when(t.toISOString())}.`);
    }
  };
  return (
    <Dialog
      open={props.open}
      onOpenChange={(o) => {
        if (o) setAt(tomorrow());
        props.onOpenChange(o);
      }}
    >
      <DialogContent>
        <DialogHeader>
          <DialogTitle>Remind me</DialogTitle>
          <DialogDescription>At the time you pick, this page shows in your inbox, and you get an email.</DialogDescription>
        </DialogHeader>
        <form class="dt-token-form" onSubmit={create}>
          <div class="dt-field">
            <Label for="dt-remind-at">When</Label>
            <Input id="dt-remind-at" type="datetime-local" required value={at()} onInput={(e) => setAt(e.currentTarget.value)} />
          </div>
          <div class="dt-field dt-grow">
            <Label for="dt-remind-note">Note</Label>
            <Input id="dt-remind-note" maxLength={1000} placeholder="Optional" value={note()} onInput={(e) => setNote(e.currentTarget.value)} />
          </div>
          <Button type="submit">Add</Button>
        </form>
        <Show when={(list() ?? []).length > 0}>
          <ul class="dt-reminders">
            <For each={list()}>{(r) => <ReminderLine r={r} onRemove={() => void remove(r.id)} />}</For>
          </ul>
        </Show>
      </DialogContent>
    </Dialog>
  );
}
