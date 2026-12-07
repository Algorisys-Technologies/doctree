/**
 * Formulas: a small expression language over a row's fields. Parsed into a
 * tree and evaluated by hand (never `eval`), so a formula can only read the
 * row it is in.
 *
 *   prop("Price") * prop("Qty")
 *   if(prop("Done"), "✓", concat(prop("Days"), " days left"))
 *   round(prop("Score") / 3, 1) >= 2 and not empty(prop("Owner"))
 *
 * Values are numbers, text, booleans or empty (null). Operators, loosest first:
 * `or`, `and`, comparisons (== != < <= > >=), + - (+ joins text), * / %,
 * then unary - and `not`. Text is in double quotes, with \" and \\ escapes.
 */

export type FormulaValue = number | string | boolean | null;

type Node =
  | { k: "lit"; v: FormulaValue }
  | { k: "prop"; name: string }
  | { k: "un"; op: "-" | "not"; a: Node }
  | { k: "bin"; op: string; a: Node; b: Node }
  | { k: "call"; fn: string; args: Node[] };

export class FormulaError extends Error {}

type Tok = { t: "num"; v: number } | { t: "str"; v: string } | { t: "id"; v: string } | { t: "op"; v: string };

function tokenize(src: string): Tok[] {
  const out: Tok[] = [];
  let i = 0;
  while (i < src.length) {
    const c = src[i]!;
    if (/\s/.test(c)) {
      i++;
    } else if (/[0-9.]/.test(c)) {
      const m = /^(\d+\.?\d*|\.\d+)(e[+-]?\d+)?/i.exec(src.slice(i));
      if (!m) throw new FormulaError(`Unexpected "${c}"`);
      out.push({ t: "num", v: Number(m[0]) });
      i += m[0].length;
    } else if (c === '"') {
      let s = "";
      i++;
      for (;;) {
        if (i >= src.length) throw new FormulaError("Text is missing its closing quote");
        const d = src[i]!;
        if (d === "\\") {
          s += src[i + 1] ?? "";
          i += 2;
        } else if (d === '"') {
          i++;
          break;
        } else {
          s += d;
          i++;
        }
      }
      out.push({ t: "str", v: s });
    } else if (/[A-Za-z_]/.test(c)) {
      const m = /^[A-Za-z_][A-Za-z0-9_]*/.exec(src.slice(i))!;
      out.push({ t: "id", v: m[0] });
      i += m[0].length;
    } else {
      const two = src.slice(i, i + 2);
      if (["==", "!=", "<=", ">=", "&&", "||"].includes(two)) {
        out.push({ t: "op", v: two === "&&" ? "and" : two === "||" ? "or" : two });
        i += 2;
      } else if ("+-*/%<>(),!".includes(c)) {
        out.push({ t: "op", v: c === "!" ? "not" : c });
        i++;
      } else {
        throw new FormulaError(`Unexpected "${c}"`);
      }
    }
  }
  return out;
}

const FUNCTIONS: Record<string, { min: number; max: number }> = {
  prop: { min: 1, max: 1 },
  if: { min: 3, max: 3 },
  concat: { min: 0, max: 99 },
  round: { min: 1, max: 2 },
  floor: { min: 1, max: 1 },
  ceil: { min: 1, max: 1 },
  abs: { min: 1, max: 1 },
  min: { min: 1, max: 99 },
  max: { min: 1, max: 99 },
  len: { min: 1, max: 1 },
  lower: { min: 1, max: 1 },
  upper: { min: 1, max: 1 },
  contains: { min: 2, max: 2 },
  empty: { min: 1, max: 1 },
  not: { min: 1, max: 1 },
  number: { min: 1, max: 1 },
  text: { min: 1, max: 1 },
};

/** The names of the functions a formula may call, for help text. */
export const FORMULA_FUNCTIONS = Object.keys(FUNCTIONS);

class Parser {
  private i = 0;
  constructor(private toks: Tok[]) {}

  parse(): Node {
    if (this.toks.length === 0) throw new FormulaError("The formula is empty");
    const n = this.or();
    if (this.i < this.toks.length) throw new FormulaError(`Unexpected "${this.peek()!.v}"`);
    return n;
  }

  private peek() {
    return this.toks[this.i];
  }
  private isOp(v: string) {
    const t = this.peek();
    return (t?.t === "op" && t.v === v) || (t?.t === "id" && t.v === v && (v === "and" || v === "or" || v === "not"));
  }
  private expect(v: string) {
    if (!this.isOp(v)) throw new FormulaError(this.peek() ? `Expected "${v}" before "${this.peek()!.v}"` : `Expected "${v}"`);
    this.i++;
  }
  private binary(next: () => Node, ops: string[]): Node {
    let a = next();
    for (;;) {
      const op = ops.find((o) => this.isOp(o));
      if (!op) return a;
      this.i++;
      a = { k: "bin", op, a, b: next() };
    }
  }
  private or = (): Node => this.binary(this.and, ["or"]);
  private and = (): Node => this.binary(this.cmp, ["and"]);
  private cmp = (): Node => this.binary(this.add, ["==", "!=", "<=", ">=", "<", ">"]);
  private add = (): Node => this.binary(this.mul, ["+", "-"]);
  private mul = (): Node => this.binary(this.unary, ["*", "/", "%"]);
  private unary = (): Node => {
    if (this.isOp("-")) {
      this.i++;
      return { k: "un", op: "-", a: this.unary() };
    }
    if (this.isOp("not") && !(this.toks[this.i + 1]?.t === "op" && this.toks[this.i + 1]!.v === "(")) {
      this.i++;
      return { k: "un", op: "not", a: this.unary() };
    }
    return this.atom();
  };
  private atom = (): Node => {
    const t = this.peek();
    if (!t) throw new FormulaError("The formula ends too early");
    this.i++;
    if (t.t === "num" || t.t === "str") return { k: "lit", v: t.v };
    if (t.t === "op" && t.v === "(") {
      const n = this.or();
      this.expect(")");
      return n;
    }
    if (t.t === "id") {
      if (t.v === "true" || t.v === "false") return { k: "lit", v: t.v === "true" };
      if (t.v === "empty" && !this.isOp("(")) return { k: "lit", v: null };
      const spec = FUNCTIONS[t.v];
      if (!spec) throw new FormulaError(`Unknown function "${t.v}"`);
      this.expect("(");
      const args: Node[] = [];
      if (!this.isOp(")")) {
        args.push(this.or());
        while (this.isOp(",")) {
          this.i++;
          args.push(this.or());
        }
      }
      this.expect(")");
      if (args.length < spec.min || args.length > spec.max)
        throw new FormulaError(`${t.v}() takes ${spec.min === spec.max ? spec.min : `${spec.min} to ${spec.max}`} values`);
      if (t.v === "prop") {
        const a = args[0]!;
        if (a.k !== "lit" || typeof a.v !== "string") throw new FormulaError('prop() takes a field name in quotes, like prop("Price")');
        return { k: "prop", name: a.v };
      }
      return { k: "call", fn: t.v, args };
    }
    throw new FormulaError(`Unexpected "${t.v}"`);
  };
}

export interface CompiledFormula {
  /** The field names the formula reads. */
  props: string[];
  run(prop: (name: string) => FormulaValue): FormulaValue;
}

const cache = new Map<string, CompiledFormula | FormulaError>();

/** Parse a formula. Throws a FormulaError with a message for people. */
export function compileFormula(src: string): CompiledFormula {
  let c = cache.get(src);
  if (!c) {
    try {
      const ast = new Parser(tokenize(src)).parse();
      const props: string[] = [];
      const walk = (n: Node) => {
        if (n.k === "prop") props.push(n.name);
        else if (n.k === "un") walk(n.a);
        else if (n.k === "bin") (walk(n.a), walk(n.b));
        else if (n.k === "call") n.args.forEach(walk);
      };
      walk(ast);
      c = { props, run: (prop) => evaluate(ast, prop) };
    } catch (e) {
      c = e instanceof FormulaError ? e : new FormulaError(String(e));
    }
    if (cache.size > 500) cache.clear();
    cache.set(src, c);
  }
  if (c instanceof FormulaError) throw c;
  return c;
}

/** The error in a formula, or null if it parses. */
export function formulaError(src: string): string | null {
  try {
    compileFormula(src);
    return null;
  } catch (e) {
    return e instanceof Error ? e.message : String(e);
  }
}

const isBlank = (v: FormulaValue) => v === null || v === "";
const toNum = (v: FormulaValue): number | null => {
  if (typeof v === "number") return Number.isFinite(v) ? v : null;
  if (typeof v === "boolean") return v ? 1 : 0;
  if (typeof v === "string" && v.trim() !== "" && Number.isFinite(Number(v))) return Number(v);
  return null;
};
const toText = (v: FormulaValue): string => (v === null ? "" : typeof v === "number" ? String(Math.round(v * 1e10) / 1e10) : String(v));
const truthy = (v: FormulaValue) => !(v === null || v === false || v === 0 || v === "");
const num = (v: number) => (Number.isFinite(v) ? v : null);

function evaluate(n: Node, prop: (name: string) => FormulaValue): FormulaValue {
  const ev = (x: Node) => evaluate(x, prop);
  switch (n.k) {
    case "lit":
      return n.v;
    case "prop":
      return prop(n.name);
    case "un": {
      const a = ev(n.a);
      if (n.op === "not") return !truthy(a);
      const x = toNum(a);
      return x === null ? null : -x;
    }
    case "bin": {
      if (n.op === "and") return truthy(ev(n.a)) && truthy(ev(n.b));
      if (n.op === "or") return truthy(ev(n.a)) || truthy(ev(n.b));
      const a = ev(n.a);
      const b = ev(n.b);
      switch (n.op) {
        case "+": {
          if (typeof a === "string" || typeof b === "string") return toText(a) + toText(b);
          const x = toNum(a);
          const y = toNum(b);
          return x === null || y === null ? null : num(x + y);
        }
        case "-":
        case "*":
        case "/":
        case "%": {
          const x = toNum(a);
          const y = toNum(b);
          if (x === null || y === null) return null;
          return num(n.op === "-" ? x - y : n.op === "*" ? x * y : n.op === "/" ? x / y : x % y);
        }
        case "==":
        case "!=": {
          const x = toNum(a);
          const y = toNum(b);
          const eq = isBlank(a) || isBlank(b) ? isBlank(a) && isBlank(b) : x !== null && y !== null ? x === y : toText(a) === toText(b);
          return n.op === "==" ? eq : !eq;
        }
        default: {
          if (isBlank(a) || isBlank(b)) return null;
          const x = toNum(a);
          const y = toNum(b);
          const c = x !== null && y !== null ? x - y : toText(a).localeCompare(toText(b));
          return n.op === "<" ? c < 0 : n.op === "<=" ? c <= 0 : n.op === ">" ? c > 0 : c >= 0;
        }
      }
    }
    case "call": {
      const args = () => n.args.map(ev);
      switch (n.fn) {
        case "if":
          return truthy(ev(n.args[0]!)) ? ev(n.args[1]!) : ev(n.args[2]!);
        case "concat":
          return args().map(toText).join("");
        case "round": {
          const [v, d] = args();
          const x = toNum(v ?? null);
          const p = 10 ** Math.max(0, Math.min(10, Math.trunc(toNum(d ?? 0) ?? 0)));
          return x === null ? null : Math.round(x * p) / p;
        }
        case "floor":
        case "ceil":
        case "abs": {
          const x = toNum(ev(n.args[0]!));
          return x === null ? null : Math[n.fn](x);
        }
        case "min":
        case "max": {
          const xs = args()
            .map(toNum)
            .filter((x): x is number => x !== null);
          return xs.length ? Math[n.fn](...xs) : null;
        }
        case "len":
          return toText(ev(n.args[0]!)).length;
        case "lower":
          return toText(ev(n.args[0]!)).toLowerCase();
        case "upper":
          return toText(ev(n.args[0]!)).toUpperCase();
        case "contains": {
          const [a, b] = args();
          return toText(a ?? null)
            .toLowerCase()
            .includes(toText(b ?? null).toLowerCase());
        }
        case "empty":
          return isBlank(ev(n.args[0]!));
        case "not":
          return !truthy(ev(n.args[0]!));
        case "number":
          return toNum(ev(n.args[0]!));
        case "text":
          return toText(ev(n.args[0]!));
      }
    }
  }
  return null;
}
