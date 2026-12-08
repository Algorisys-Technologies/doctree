import { For, Show, createEffect, createSignal } from "solid-js";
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
import { ApiError, type AiProvider, type AiSettings, type Session } from "../api";

const NAMES: Record<AiProvider, string> = { anthropic: "Claude (Anthropic)", openai: "OpenAI", gemini: "Gemini (Google)" };
const KEY_HELP: Record<AiProvider, string> = {
  anthropic: "From console.anthropic.com, under API keys.",
  openai: "From platform.openai.com, under API keys.",
  gemini: "From aistudio.google.com, under Get API key.",
};

/**
 * Which AI the workspace uses: the server's, or its own provider and API key.
 * Owners change it; the key is checked with the provider before it is saved,
 * and never shown again (only its last four characters).
 */
export function AiSettingsDialog(props: {
  session: Session;
  workspaceId: string;
  open: boolean;
  onOpenChange(open: boolean): void;
  onChanged(): void;
}) {
  const [settings, setSettings] = createSignal<AiSettings | null>(null);
  const [provider, setProvider] = createSignal<AiProvider>("anthropic");
  const [model, setModel] = createSignal("");
  const [key, setKey] = createSignal("");
  const [message, setMessage] = createSignal<{ ok: boolean; text: string } | null>(null);
  const [busy, setBusy] = createSignal(false);

  const show = (s: AiSettings) => {
    setSettings(s);
    setProvider(s.source === "workspace" && s.provider ? s.provider : (s.provider ?? "anthropic"));
    setModel(s.source === "workspace" ? (s.model ?? "") : "");
    setKey("");
  };
  createEffect(() => {
    if (!props.open) return;
    setMessage(null);
    props.session.aiSettings(props.workspaceId).then(show, (err) =>
      setMessage({ ok: false, text: err instanceof ApiError ? err.message : "Could not reach the server." }),
    );
  });

  const own = () => settings()?.source === "workspace";
  /** The saved key can stay: same provider as saved, and no new one typed. */
  const keepsKey = () => own() && settings()?.provider === provider();
  const defaultModel = () => settings()?.providers.find((p) => p.id === provider())?.defaultModel ?? "";

  const run = async (job: () => Promise<AiSettings>, done: string) => {
    setBusy(true);
    setMessage(null);
    try {
      show(await job());
      setMessage({ ok: true, text: done });
      props.onChanged();
    } catch (err) {
      setMessage({ ok: false, text: err instanceof ApiError ? err.message : "Could not reach the server." });
    } finally {
      setBusy(false);
    }
  };
  const save = (e: SubmitEvent) => {
    e.preventDefault();
    void run(
      () => props.session.setAiSettings(props.workspaceId, { provider: provider(), model: model().trim(), key: key().trim() }),
      "Saved. The key works.",
    );
  };
  const useServer = () => void run(() => props.session.clearAiSettings(props.workspaceId), "The workspace's key is removed.");

  const current = () => {
    const s = settings();
    if (!s) return "";
    if (s.source === "workspace") return `This workspace uses its own ${NAMES[s.provider!]} key (…${s.keyHint ?? ""}), model ${s.model}.`;
    if (s.source === "server") return `This workspace uses the server's AI: ${NAMES[s.provider!]}, model ${s.model}.`;
    return "AI is off: the server has no AI. Add your own key to turn it on.";
  };

  return (
    <Dialog open={props.open} onOpenChange={props.onOpenChange}>
      <DialogContent>
        <DialogHeader>
          <DialogTitle>AI for this workspace</DialogTitle>
          <DialogDescription>
            Writing with AI and Ask your workspace can use your own account with Claude, OpenAI or Gemini. Requests from every member then
            go to that provider, billed to your key.
          </DialogDescription>
        </DialogHeader>
        <Show when={settings()}>
          <p class="dt-muted">{current()}</p>
          <Show when={settings()!.canManage} fallback={<p class="dt-muted">Only the workspace's owner can change this.</p>}>
            <form class="dt-auth-form" onSubmit={save}>
              <div class="dt-field">
                <Label for="dt-ai-provider">Provider</Label>
                <NativeSelect
                  id="dt-ai-provider"
                  value={provider()}
                  onChange={(e) => {
                    setProvider(e.currentTarget.value as AiProvider);
                    setModel("");
                  }}
                >
                  <For each={settings()!.providers}>{(p) => <option value={p.id}>{NAMES[p.id]}</option>}</For>
                </NativeSelect>
              </div>
              <div class="dt-field">
                <Label for="dt-ai-model">Model</Label>
                <Input
                  id="dt-ai-model"
                  placeholder={`${defaultModel()} (default)`}
                  value={model()}
                  onInput={(e) => setModel(e.currentTarget.value)}
                  autocomplete="off"
                  spellcheck={false}
                />
              </div>
              <div class="dt-field">
                <Label for="dt-ai-key">API key</Label>
                <Input
                  id="dt-ai-key"
                  type="password"
                  autocomplete="off"
                  required={!keepsKey()}
                  placeholder={keepsKey() ? `Saved key …${settings()!.keyHint ?? ""} (leave empty to keep it)` : ""}
                  value={key()}
                  onInput={(e) => setKey(e.currentTarget.value)}
                />
                <span class="dt-muted dt-small">{KEY_HELP[provider()]} It is stored encrypted and never shown again.</span>
              </div>
              <div class="dt-ai-actions">
                <Show when={own()}>
                  <Button type="button" variant="outline" disabled={busy()} onClick={useServer}>
                    {settings()!.server ? "Use the server's AI" : "Remove the key"}
                  </Button>
                </Show>
                <Button type="submit" loading={busy()}>
                  {busy() ? "Checking the key…" : "Save"}
                </Button>
              </div>
            </form>
          </Show>
        </Show>
        <Show when={message()}>
          {(m) => (
            <Alert color={m().ok ? "success" : "error"} variant="soft">
              <AlertDescription>{m().text}</AlertDescription>
            </Alert>
          )}
        </Show>
      </DialogContent>
    </Dialog>
  );
}
