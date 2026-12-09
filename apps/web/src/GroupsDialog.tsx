import { For, Show, createResource, createSignal } from "solid-js";
import {
  Alert,
  AlertDescription,
  Button,
  Dialog,
  DialogContent,
  DialogDescription,
  DialogHeader,
  DialogTitle,
  Input,
  Label,
  NativeSelect,
} from "@algorisys/zen-ui-solid";
import { ApiError, type Group, type Session } from "./api";

/**
 * The workspace's groups (owners and admins): make, rename and delete them,
 * and say who is in them. Restricted pages are shared with groups as well as
 * with people.
 */
export function GroupsDialog(props: { session: Session; workspaceId: string; open: boolean; onOpenChange(open: boolean): void }) {
  const ws = () => (props.open ? props.workspaceId : null);
  const [groups, { mutate, refetch }] = createResource(ws, (id) => props.session.groups(id));
  const [members] = createResource(ws, (id) => props.session.members(id));
  const [name, setName] = createSignal("");
  const [error, setError] = createSignal("");
  const [busy, setBusy] = createSignal(false);
  const [renaming, setRenaming] = createSignal<string | null>(null);
  const [newName, setNewName] = createSignal("");
  const [deleting, setDeleting] = createSignal<string | null>(null);

  /** People who may be in groups: members and admins, not guests or bots. */
  const people = () => (members() ?? []).filter((m) => m.role !== "guest" && !m.bot);
  const fail = (err: unknown) => setError(err instanceof ApiError ? err.message : "Could not reach the server.");
  const act = async (fn: () => Promise<unknown>) => {
    setError("");
    try {
      await fn();
    } catch (err) {
      fail(err);
    }
    await refetch();
  };
  /** Show a changed group at once, before the list is read again. */
  const put = (g: Group) => mutate((list) => list?.map((x) => (x.id === g.id ? g : x)));

  const create = async (e: SubmitEvent) => {
    e.preventDefault();
    setBusy(true);
    await act(async () => {
      await props.session.createGroup(props.workspaceId, name().trim());
      setName("");
    });
    setBusy(false);
  };

  return (
    <Dialog open={props.open} onOpenChange={props.onOpenChange}>
      <DialogContent class="dt-groups">
        <DialogHeader>
          <DialogTitle>Groups</DialogTitle>
          <DialogDescription>
            Groups of members, such as teams. Give a group access to a restricted page or space, and everyone in it gets
            that access.
          </DialogDescription>
        </DialogHeader>
        <form class="dt-share-form" onSubmit={create}>
          <div class="dt-field dt-grow">
            <Label for="dt-group-name">New group</Label>
            <Input
              id="dt-group-name"
              required
              maxLength={100}
              placeholder="Finance"
              value={name()}
              onInput={(e) => setName(e.currentTarget.value)}
            />
          </div>
          <Button type="submit" loading={busy()} disabled={!name().trim()}>
            Make group
          </Button>
        </form>
        <Show when={error()}>
          <Alert color="error" variant="soft">
            <AlertDescription>{error()}</AlertDescription>
          </Alert>
        </Show>
        <Show when={!groups.loading || groups()} fallback={<p class="dt-muted">Loading…</p>}>
          <Show when={(groups() ?? []).length} fallback={<p class="dt-muted">No groups yet.</p>}>
            <ul class="dt-webhook-list" aria-label="Groups">
              <For each={groups() ?? []}>
                {(g) => {
                  const outside = () => people().filter((p) => !g.members.some((m) => m.user_id === p.user_id));
                  return (
                    <li>
                      <div class="dt-webhook-head">
                        <Show
                          when={renaming() === g.id}
                          fallback={
                            <div class="dt-webhook-what">
                              <strong>{g.name}</strong>
                              <span class="dt-muted">
                                {g.members.length === 1 ? "1 person" : `${g.members.length} people`}
                              </span>
                            </div>
                          }
                        >
                          <form
                            class="dt-group-rename"
                            onSubmit={(e) => {
                              e.preventDefault();
                              void act(async () => put(await props.session.renameGroup(props.workspaceId, g.id, newName().trim()))).then(
                                () => setRenaming(null),
                              );
                            }}
                          >
                            <Input
                              aria-label={`New name for ${g.name}`}
                              required
                              maxLength={100}
                              value={newName()}
                              onInput={(e) => setNewName(e.currentTarget.value)}
                            />
                            <Button size="sm" type="submit">
                              Save
                            </Button>
                            <Button size="sm" variant="ghost" onClick={() => setRenaming(null)}>
                              Cancel
                            </Button>
                          </form>
                        </Show>
                      </div>
                      <ul class="dt-group-members" aria-label={`People in ${g.name}`}>
                        <For each={g.members}>
                          {(m) => (
                            <li>
                              <span class="dt-member-name">{m.name || m.email}</span>
                              <span class="dt-muted">{m.email}</span>
                              <button
                                type="button"
                                class="dt-link dt-role"
                                aria-label={`Take ${m.name || m.email} out of ${g.name}`}
                                onClick={() => void act(async () => put(await props.session.setInGroup(props.workspaceId, g.id, m.user_id, false)))}
                              >
                                Remove
                              </button>
                            </li>
                          )}
                        </For>
                      </ul>
                      <div class="dt-webhook-actions">
                        <Show when={outside().length}>
                          <NativeSelect
                            aria-label={`Add someone to ${g.name}`}
                            value=""
                            onChange={(e) => {
                              const user = e.currentTarget.value;
                              e.currentTarget.value = "";
                              if (user) void act(async () => put(await props.session.setInGroup(props.workspaceId, g.id, user, true)));
                            }}
                          >
                            <option value="">Add someone…</option>
                            <For each={outside()}>{(p) => <option value={p.user_id}>{p.name ? `${p.name} (${p.email})` : p.email}</option>}</For>
                          </NativeSelect>
                        </Show>
                        <Button
                          size="sm"
                          variant="ghost"
                          onClick={() => {
                            setNewName(g.name);
                            setRenaming(g.id);
                          }}
                        >
                          Rename
                        </Button>
                        <Show
                          when={deleting() === g.id}
                          fallback={
                            <Button size="sm" variant="ghost" onClick={() => setDeleting(g.id)}>
                              Delete
                            </Button>
                          }
                        >
                          <Button
                            size="sm"
                            color="error"
                            onClick={() => void act(() => props.session.deleteGroup(props.workspaceId, g.id)).then(() => setDeleting(null))}
                          >
                            Delete {g.name}: its people lose what it gave them
                          </Button>
                          <Button size="sm" variant="ghost" onClick={() => setDeleting(null)}>
                            Keep
                          </Button>
                        </Show>
                      </div>
                    </li>
                  );
                }}
              </For>
            </ul>
          </Show>
        </Show>
      </DialogContent>
    </Dialog>
  );
}
