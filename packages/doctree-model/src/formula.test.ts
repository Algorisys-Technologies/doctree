import { describe, expect, test } from "bun:test";
import { compileFormula, formulaError, type FormulaValue } from "./formula";

const row: Record<string, FormulaValue> = { Price: 12.5, Qty: 4, Name: "Lamp", Done: true, Notes: null, Code: "7" };
const run = (src: string) => compileFormula(src).run((name) => row[name] ?? null);

describe("formulas", () => {
  test("arithmetic and precedence", () => {
    expect(run('prop("Price") * prop("Qty")')).toBe(50);
    expect(run("1 + 2 * 3")).toBe(7);
    expect(run("(1 + 2) * 3")).toBe(9);
    expect(run("-2 * -3")).toBe(6);
    expect(run("7 % 4")).toBe(3);
    expect(run("1 / 0")).toBeNull();
    expect(run('prop("Notes") + 1')).toBeNull();
    expect(run('prop("Code") * 2')).toBe(14);
  });

  test("text", () => {
    expect(run('prop("Name") + " x" + prop("Qty")')).toBe("Lamp x4");
    expect(run('concat(prop("Name"), ": ", round(10 / 3, 2))')).toBe("Lamp: 3.33");
    expect(run('upper(prop("Name"))')).toBe("LAMP");
    expect(run('len("héllo")')).toBe(5);
    expect(run('contains(prop("Name"), "am")')).toBe(true);
    expect(run('"a \\"quoted\\" word"')).toBe('a "quoted" word');
  });

  test("logic", () => {
    expect(run('if(prop("Done"), "✓", "…")')).toBe("✓");
    expect(run('prop("Qty") >= 4 and not empty(prop("Name"))')).toBe(true);
    expect(run('prop("Qty") > 4 || prop("Done") == false')).toBe(false);
    expect(run('empty(prop("Notes"))')).toBe(true);
    expect(run('prop("Notes") == empty')).toBe(true);
    expect(run("not true")).toBe(false);
    expect(run('"b" > "a"')).toBe(true);
    expect(run("max(3, 9, 2) - min(4, 1)")).toBe(8);
  });

  test("lists the fields it reads", () => {
    expect(compileFormula('prop("A") + if(prop("B"), 1, prop("C"))').props).toEqual(["A", "B", "C"]);
  });

  test("errors are messages for people", () => {
    expect(formulaError("")).toBe("The formula is empty");
    expect(formulaError("1 +")).toBe("The formula ends too early");
    expect(formulaError("foo(1)")).toBe('Unknown function "foo"');
    expect(formulaError("round()")).toBe("round() takes 1 to 2 values");
    expect(formulaError("prop(Price)")).toContain("Unknown function");
    expect(formulaError("prop(1)")).toContain("field name in quotes");
    expect(formulaError('"open')).toBe("Text is missing its closing quote");
    expect(formulaError("(1 + 2")).toBe('Expected ")"');
    expect(formulaError("1 2")).toBe('Unexpected "2"');
    expect(formulaError("2 * $")).toBe('Unexpected "$"');
    expect(formulaError('prop("A") * 2')).toBeNull();
  });
});
