import { For, Show, createEffect, createResource, createSignal, on } from "solid-js";
import {
  Alert,
  AlertDescription,
  Button,
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
  Icon,
  NativeSelect,
  Label,
  toast,
} from "@algorisys/zen-ui-solid";
import { ApiError, type AccessLevel, type Grant } from "./api";
import type { Workspace } from "./workspace";

const LEVELS: Array<[AccessLevel, string]> = [
  ["view", "Can view"],
  ["comment", "Can comment"],
  ["edit", "Can edit"],
];

/**
 * Who may open a page and everything under it: every member, or only the
 * people and groups on its list (and the workspace's owner and admins).
 */
export function PermissionsDialog(props: { ws: Workspace; pageId: string; pageName: string; open: boolean; onOpenChange(open: boolean): void }) {
  const session = props.ws.session!;
  const key = () => (props.open ? props.pageId : null);
  const [perms, { refetch }] = createResource(key, (page) => session.permissions(props.ws.id, page));
  const [members] = createResource(key, () => session.members(props.ws.id));
  const [groups] = createResource(key, () => session.groups(props.ws.id));
  const [restricted, setRestricted] = createSignal(false);
  const [list, setList] = createSignal<Grant[]>([]);
  const [error, setError] = createSignal("");
  const [busy, setBusy] = createSignal(false);

  // Start from what the server says: the page's own list, or the one above it to copy.
  createEffect(
    on(perms, (p) => {
      if (!p) return;
      setRestricted(p.restricted);
      setList(p.access);
      setError("");
    }),
  );

  const canManage = () => perms()?.can_manage === true;
  const parentName = () => {
    const by = perms()?.restricted_by;
    return by ? props.ws.folder.meta(by)?.name || "Untitled" : "";
  };
  const onList = (kind: string, id: string) => list().some((g) => g.kind === kind && g.id === id);
  /** Members and groups not on the list yet, for the add menu. */
  const people = () => (members() ?? []).filter((m) => m.role !== "guest" && !onList("person", m.user_id));
  const freeGroups = () => (groups() ?? []).filter((g) => !onList("group", g.id));

  const add = (value: string) => {
    const [kind, id] = value.split(":") as ["person" | "group", string];
    if (kind === "group") {
      const g = groups()?.find((x) => x.id === id);
      if (g) setList([...list(), { kind, id, name: g.name, email: null, level: "view" }]);
    } else {
      const m = members()?.find((x) => x.user_id === id);
      if (m) setList([...list(), { kind, id, name: m.name, email: m.email, level: "view" }]);
    }
  };
  const setLevel = (g: Grant, level: AccessLevel) => setList(list().map((x) => (x === g ? { ...x, level } : x)));
  const remove = (g: Grant) => setList(list().filter((x) => x !== g));

  const save = async () => {
    setBusy(true);
    setError("");
    try {
      const access = list().map((g) => (g.kind === "group" ? { group_id: g.id, level: g.level } : { user_id: g.id, level: g.level }));
      await session.setPermissions(props.ws.id, props.pageId, restricted(), restricted() ? access : []);
      await props.ws.refreshSections?.();
      await refetch();
      toast.success(restricted() ? "Only the people and groups on the list can open this page now." : "Everyone in the workspace can open this page now.");
      props.onOpenChange(false);
    } catch (e) {
      setError(e instanceof ApiError ? e.message : "Could not reach the server.");
    } finally {
      setBusy(false);
    }
  };

  return (
    <Dialog open={props.open} onOpenChange={props.onOpenChange}>
      <DialogContent class="dt-permissions">
        <DialogHeader>
          <DialogTitle>Who can open “{props.pageName || "Untitled"}”</DialogTitle>
          <DialogDescription>
            This applies to the page and every page under it. The workspace's owner and admins can always open it. A page
            restricted on its own has its own list, even under this one.
          </DialogDescription>
        </DialogHeader>
        <Show when={perms()} fallback={<p class="dt-muted">Loading…</p>}>
          <div class="dt-field">
            <Label for="dt-perm-who">Who can open it</Label>
            <NativeSelect
              id="dt-perm-who"
              value={restricted() ? "only" : "everyone"}
              disabled={!canManage()}
              onChange={(e) => setRestricted(e.currentTarget.value === "only")}
            >
              <option value="everyone">
                {perms()?.restricted_by ? `Same as “${parentName()}”, the restricted page above` : "Everyone in the workspace"}
              </option>
              <option value="only">Only the people and groups below</option>
            </NativeSelect>
          </div>
          <Show when={restricted() || perms()?.restricted_by}>
            <ul class="dt-perm-list" aria-label="People and groups who can open the page">
              <For each={list()} fallback={<li class="dt-muted">Nobody yet besides you, the owner and admins.</li>}>
                {(g) => (
                  <li>
                    <span class="dt-perm-kind" title={g.kind === "group" ? "Group" : "Person"}>
                      <Show when={g.kind === "group"}>
                        <Icon name="users" size={14} />
                      </Show>
                    </span>
                    <span class="dt-perm-who">
                      <span class="dt-member-name">{g.name || g.email}</span>
                      <Show when={g.email && g.name}>
                        <span class="dt-muted dt-small">{g.email}</span>
                      </Show>
                    </span>
                    <NativeSelect
                      aria-label={`What ${g.name || g.email} can do`}
                      value={g.level}
                      disabled={!canManage() || !restricted()}
                      onChange={(e) => setLevel(g, e.currentTarget.value as AccessLevel)}
                    >
                      <For each={LEVELS}>{([v, label]) => <option value={v}>{label}</option>}</For>
                    </NativeSelect>
                    <Show when={canManage() && restricted()}>
                      <button type="button" class="dt-link dt-role" aria-label={`Take ${g.name || g.email} off the list`} onClick={() => remove(g)}>
                        Remove
                      </button>
                    </Show>
                  </li>
                )}
              </For>
            </ul>
            <Show when={canManage() && restricted() && (people().length || freeGroups().length)}>
              <NativeSelect
                aria-label="Add a person or group"
                value=""
                onChange={(e) => {
                  const v = e.currentTarget.value;
                  e.currentTarget.value = "";
                  if (v) add(v);
                }}
              >
                <option value="">Add a person or group…</option>
                <Show when={freeGroups().length}>
                  <optgroup label="Groups">
                    <For each={freeGroups()}>{(g) => <option value={`group:${g.id}`}>{g.name}</option>}</For>
                  </optgroup>
                </Show>
                <Show when={people().length}>
                  <optgroup label="People">
                    <For each={people()}>{(m) => <option value={`person:${m.user_id}`}>{m.name ? `${m.name} (${m.email})` : m.email}</option>}</For>
                  </optgroup>
                </Show>
              </NativeSelect>
            </Show>
          </Show>
          <Show when={!canManage()}>
            <p class="dt-muted dt-small">Only the workspace's owner and admins, and people who can edit this page, change who can open it.</p>
          </Show>
          <Show when={error()}>
            <Alert color="error" variant="soft">
              <AlertDescription>{error()}</AlertDescription>
            </Alert>
          </Show>
          <Show when={canManage()}>
            <DialogFooter>
              <Button variant="ghost" onClick={() => props.onOpenChange(false)}>
                Cancel
              </Button>
              <Button loading={busy()} onClick={() => void save()}>
                Save
              </Button>
            </DialogFooter>
          </Show>
        </Show>
      </DialogContent>
    </Dialog>
  );
}
