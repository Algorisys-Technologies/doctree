import { baseKeymap, chainCommands, toggleMark } from "prosemirror-commands";
import { keymap } from "prosemirror-keymap";
import type { Command, Plugin } from "prosemirror-state";
import { backspaceBlock, codeNewline, enterBlock, exitCode, setBlockType, shiftIndent } from "./commands";
import { backspaceColumn } from "./columns";
import { schema } from "./schema";

/** The editor's keys. `undo` and `redo` come from the storage adapter. */
export function blockKeymap(undo: Command, redo: Command): Plugin[] {
  const m = schema.marks;
  const n = schema.nodes;
  return [
    keymap({
      "Mod-z": undo,
      "Mod-y": redo,
      "Shift-Mod-z": redo,
      "Mod-b": toggleMark(m.bold!),
      "Mod-i": toggleMark(m.italic!),
      "Mod-u": toggleMark(m.underline!),
      "Shift-Mod-s": toggleMark(m.strike!),
      "Mod-e": toggleMark(m.inlineCode!),
      Enter: chainCommands(codeNewline, enterBlock),
      "Mod-Enter": exitCode,
      Backspace: chainCommands(backspaceBlock, backspaceColumn),
      // Tab never leaves the editor, even when the block cannot indent further.
      Tab: chainCommands(shiftIndent(1), () => true),
      "Shift-Tab": chainCommands(shiftIndent(-1), () => true),
      "Mod-Alt-0": setBlockType(n.paragraph!),
      "Mod-Alt-1": setBlockType(n.heading!, { level: 1 }),
      "Mod-Alt-2": setBlockType(n.heading!, { level: 2 }),
      "Mod-Alt-3": setBlockType(n.heading!, { level: 3 }),
    }),
    keymap(baseKeymap),
  ];
}
