/**
 * Timelines place rows as bars between a start date and an end date (both
 * date cells, `YYYY-MM-DD`). Days are counted in UTC so daylight saving never
 * makes a day 23 or 25 hours long.
 */

const DAY = 86_400_000;
const DATE = /^(\d{4})-(\d{2})-(\d{2})/;

/** Days since 1970-01-01 for a date cell (a time after the date is ignored), or null. */
export function dayNumber(date: unknown): number | null {
  if (typeof date !== "string") return null;
  const m = DATE.exec(date);
  if (!m) return null;
  const t = Date.UTC(Number(m[1]), Number(m[2]) - 1, Number(m[3]));
  return Number.isNaN(t) ? null : Math.round(t / DAY);
}

/** The date cell for a day number. */
export function dayDate(day: number): string {
  return new Date(day * DAY).toISOString().slice(0, 10);
}

export interface Bar {
  id: string;
  /** First and last day, inclusive (start ≤ end). */
  start: number;
  end: number;
}

/**
 * Bars for rows with a start date. No end date (or no end field): one day.
 * An end before the start is read as the other way round.
 */
export function timelineBars(
  rows: Array<{ id: string; cells: Record<string, unknown> }>,
  startField: string,
  endField?: string,
): Bar[] {
  const bars: Bar[] = [];
  for (const r of rows) {
    const s = dayNumber(r.cells[startField]);
    if (s === null) continue;
    const e = endField ? (dayNumber(r.cells[endField]) ?? s) : s;
    bars.push({ id: r.id, start: Math.min(s, e), end: Math.max(s, e) });
  }
  return bars;
}

/**
 * The dates a bar gets when it is moved (`edge` "both") or one end is
 * dragged, by `days`. An end is never dragged past the other.
 */
export function moveBar(bar: Bar, days: number, edge: "both" | "start" | "end"): { start: string; end: string } {
  let { start, end } = bar;
  if (edge !== "end") start += days;
  if (edge !== "start") end += days;
  if (edge === "start") start = Math.min(start, end);
  if (edge === "end") end = Math.max(start, end);
  return { start: dayDate(start), end: dayDate(end) };
}
