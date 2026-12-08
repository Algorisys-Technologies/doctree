export interface Mentionable {
  id: string;
  name: string;
}

/** The @mention being typed just before the caret, if any. */
export function mentionQuery(text: string, caret: number): { at: number; query: string } | null {
  const m = /(^|\s)@([^\s@]{0,30})$/.exec(text.slice(0, caret));
  return m ? { at: caret - m[2]!.length - 1, query: m[2]! } : null;
}

/** The people still mentioned in `body`: picked, and their "@Name" still there. */
export function mentionsIn(body: string, picked: Mentionable[]): string[] {
  const ids: string[] = [];
  for (const p of picked) if (body.includes(`@${p.name}`) && !ids.includes(p.id)) ids.push(p.id);
  return ids;
}
