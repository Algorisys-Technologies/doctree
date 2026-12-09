//! Formulas, as the app evaluates them (packages/doctree-model/src/formula.ts),
//! so values read through the API match what people see. Parsed into a tree
//! and evaluated by hand; a formula can only read the row it is in.
//!
//! Values are numbers, text, booleans or empty. Operators, loosest first:
//! `or`, `and`, comparisons (== != < <= > >=), + - (+ joins text), * / %,
//! then unary - and `not`. Text is in double quotes, with \" and \\ escapes.

use std::fmt;

/// A formula's value.
#[derive(Debug, Clone, PartialEq)]
pub enum FormulaValue {
    Null,
    Number(f64),
    Text(String),
    Bool(bool),
}

use FormulaValue as V;

/// A formula that does not parse, with a message for people.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormulaError(pub String);

impl fmt::Display for FormulaError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for FormulaError {}

fn err<T>(msg: impl Into<String>) -> Result<T, FormulaError> {
    Err(FormulaError(msg.into()))
}

#[derive(Debug, Clone)]
enum Node {
    Lit(FormulaValue),
    Prop(String),
    Neg(Box<Node>),
    Not(Box<Node>),
    Bin(String, Box<Node>, Box<Node>),
    Call(String, Vec<Node>),
}

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Num(f64),
    Str(String),
    Id(String),
    Op(String),
}

impl Tok {
    fn text(&self) -> String {
        match self {
            Tok::Num(n) => js_number(*n),
            Tok::Str(s) | Tok::Id(s) | Tok::Op(s) => s.clone(),
        }
    }
}

fn tokenize(src: &str) -> Result<Vec<Tok>, FormulaError> {
    let chars: Vec<char> = src.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c.is_whitespace() {
            i += 1;
        } else if c.is_ascii_digit() || c == '.' {
            // (\d+\.?\d*|\.\d+)(e[+-]?\d+)?
            let start = i;
            let mut j = i;
            if c == '.' {
                j += 1;
                if !chars.get(j).is_some_and(char::is_ascii_digit) {
                    return err(format!("Unexpected \"{c}\""));
                }
                while chars.get(j).is_some_and(char::is_ascii_digit) {
                    j += 1;
                }
            } else {
                while chars.get(j).is_some_and(char::is_ascii_digit) {
                    j += 1;
                }
                if chars.get(j) == Some(&'.') {
                    j += 1;
                    while chars.get(j).is_some_and(char::is_ascii_digit) {
                        j += 1;
                    }
                }
            }
            if matches!(chars.get(j), Some('e' | 'E')) {
                let mut k = j + 1;
                if matches!(chars.get(k), Some('+' | '-')) {
                    k += 1;
                }
                if chars.get(k).is_some_and(char::is_ascii_digit) {
                    while chars.get(k).is_some_and(char::is_ascii_digit) {
                        k += 1;
                    }
                    j = k;
                }
            }
            let text: String = chars[start..j].iter().collect();
            let n: f64 = text
                .parse()
                .or_else(|_| format!("{text}0").parse())
                .map_err(|_| FormulaError(format!("Unexpected \"{c}\"")))?;
            out.push(Tok::Num(n));
            i = j;
        } else if c == '"' {
            let mut s = String::new();
            i += 1;
            loop {
                let Some(&d) = chars.get(i) else {
                    return err("Text is missing its closing quote");
                };
                if d == '\\' {
                    if let Some(&e) = chars.get(i + 1) {
                        s.push(e);
                    }
                    i += 2;
                } else if d == '"' {
                    i += 1;
                    break;
                } else {
                    s.push(d);
                    i += 1;
                }
            }
            out.push(Tok::Str(s));
        } else if c.is_ascii_alphabetic() || c == '_' {
            let start = i;
            while chars
                .get(i)
                .is_some_and(|c| c.is_ascii_alphanumeric() || *c == '_')
            {
                i += 1;
            }
            out.push(Tok::Id(chars[start..i].iter().collect()));
        } else {
            let two: String = chars[i..(i + 2).min(chars.len())].iter().collect();
            if ["==", "!=", "<=", ">=", "&&", "||"].contains(&two.as_str()) {
                out.push(Tok::Op(match two.as_str() {
                    "&&" => "and".into(),
                    "||" => "or".into(),
                    _ => two,
                }));
                i += 2;
            } else if "+-*/%<>(),!".contains(c) {
                out.push(Tok::Op(if c == '!' {
                    "not".into()
                } else {
                    c.to_string()
                }));
                i += 1;
            } else {
                return err(format!("Unexpected \"{c}\""));
            }
        }
    }
    Ok(out)
}

/// The functions a formula may call, with how many values each takes.
const FUNCTIONS: &[(&str, usize, usize)] = &[
    ("prop", 1, 1),
    ("if", 3, 3),
    ("concat", 0, 99),
    ("round", 1, 2),
    ("floor", 1, 1),
    ("ceil", 1, 1),
    ("abs", 1, 1),
    ("min", 1, 99),
    ("max", 1, 99),
    ("len", 1, 1),
    ("lower", 1, 1),
    ("upper", 1, 1),
    ("contains", 2, 2),
    ("empty", 1, 1),
    ("not", 1, 1),
    ("number", 1, 1),
    ("text", 1, 1),
];

/// The names of the functions a formula may call.
pub fn formula_functions() -> impl Iterator<Item = &'static str> {
    FUNCTIONS.iter().map(|(name, ..)| *name)
}

struct Parser {
    toks: Vec<Tok>,
    i: usize,
}

impl Parser {
    fn parse(mut self) -> Result<Node, FormulaError> {
        if self.toks.is_empty() {
            return err("The formula is empty");
        }
        let n = self.or()?;
        if let Some(t) = self.toks.get(self.i) {
            return err(format!("Unexpected \"{}\"", t.text()));
        }
        Ok(n)
    }

    fn is_op(&self, v: &str) -> bool {
        match self.toks.get(self.i) {
            Some(Tok::Op(o)) => o == v,
            Some(Tok::Id(id)) => id == v && matches!(v, "and" | "or" | "not"),
            _ => false,
        }
    }

    fn expect(&mut self, v: &str) -> Result<(), FormulaError> {
        if !self.is_op(v) {
            return match self.toks.get(self.i) {
                Some(t) => err(format!("Expected \"{v}\" before \"{}\"", t.text())),
                None => err(format!("Expected \"{v}\"")),
            };
        }
        self.i += 1;
        Ok(())
    }

    fn binary(
        &mut self,
        next: fn(&mut Self) -> Result<Node, FormulaError>,
        ops: &[&str],
    ) -> Result<Node, FormulaError> {
        let mut a = next(self)?;
        loop {
            let Some(op) = ops.iter().find(|o| self.is_op(o)) else {
                return Ok(a);
            };
            self.i += 1;
            let b = next(self)?;
            a = Node::Bin((*op).to_owned(), Box::new(a), Box::new(b));
        }
    }

    fn or(&mut self) -> Result<Node, FormulaError> {
        self.binary(Self::and, &["or"])
    }
    fn and(&mut self) -> Result<Node, FormulaError> {
        self.binary(Self::cmp, &["and"])
    }
    fn cmp(&mut self) -> Result<Node, FormulaError> {
        self.binary(Self::add, &["==", "!=", "<=", ">=", "<", ">"])
    }
    fn add(&mut self) -> Result<Node, FormulaError> {
        self.binary(Self::mul, &["+", "-"])
    }
    fn mul(&mut self) -> Result<Node, FormulaError> {
        self.binary(Self::unary, &["*", "/", "%"])
    }

    fn unary(&mut self) -> Result<Node, FormulaError> {
        if self.is_op("-") {
            self.i += 1;
            return Ok(Node::Neg(Box::new(self.unary()?)));
        }
        let call_follows = matches!(self.toks.get(self.i + 1), Some(Tok::Op(o)) if o == "(");
        if self.is_op("not") && !call_follows {
            self.i += 1;
            return Ok(Node::Not(Box::new(self.unary()?)));
        }
        self.atom()
    }

    fn atom(&mut self) -> Result<Node, FormulaError> {
        let Some(t) = self.toks.get(self.i).cloned() else {
            return err("The formula ends too early");
        };
        self.i += 1;
        match t {
            Tok::Num(n) => Ok(Node::Lit(V::Number(n))),
            Tok::Str(s) => Ok(Node::Lit(V::Text(s))),
            Tok::Op(o) if o == "(" => {
                let n = self.or()?;
                self.expect(")")?;
                Ok(n)
            }
            Tok::Id(id) => {
                if id == "true" || id == "false" {
                    return Ok(Node::Lit(V::Bool(id == "true")));
                }
                if id == "empty" && !self.is_op("(") {
                    return Ok(Node::Lit(V::Null));
                }
                let Some(&(_, min, max)) = FUNCTIONS.iter().find(|(name, ..)| *name == id) else {
                    return err(format!("Unknown function \"{id}\""));
                };
                self.expect("(")?;
                let mut args = Vec::new();
                if !self.is_op(")") {
                    args.push(self.or()?);
                    while self.is_op(",") {
                        self.i += 1;
                        args.push(self.or()?);
                    }
                }
                self.expect(")")?;
                if args.len() < min || args.len() > max {
                    let n = if min == max {
                        min.to_string()
                    } else {
                        format!("{min} to {max}")
                    };
                    return err(format!("{id}() takes {n} values"));
                }
                if id == "prop" {
                    return match &args[0] {
                        Node::Lit(V::Text(name)) => Ok(Node::Prop(name.clone())),
                        _ => err("prop() takes a field name in quotes, like prop(\"Price\")"),
                    };
                }
                Ok(Node::Call(id, args))
            }
            other => err(format!("Unexpected \"{}\"", other.text())),
        }
    }
}

/// A parsed formula.
#[derive(Debug, Clone)]
pub struct Formula {
    ast: Node,
    /// The field names it reads, in order.
    pub props: Vec<String>,
}

impl Formula {
    pub fn parse(src: &str) -> Result<Self, FormulaError> {
        let ast = Parser {
            toks: tokenize(src)?,
            i: 0,
        }
        .parse()?;
        let mut props = Vec::new();
        fn walk(n: &Node, out: &mut Vec<String>) {
            match n {
                Node::Prop(name) => out.push(name.clone()),
                Node::Neg(a) | Node::Not(a) => walk(a, out),
                Node::Bin(_, a, b) => {
                    walk(a, out);
                    walk(b, out);
                }
                Node::Call(_, args) => args.iter().for_each(|a| walk(a, out)),
                Node::Lit(_) => {}
            }
        }
        walk(&ast, &mut props);
        Ok(Self { ast, props })
    }

    /// Evaluate, reading fields by name through `prop`.
    pub fn run(&self, prop: &mut dyn FnMut(&str) -> FormulaValue) -> FormulaValue {
        evaluate(&self.ast, prop)
    }
}

/// The error in a formula, or None if it parses.
pub fn formula_error(src: &str) -> Option<String> {
    Formula::parse(src).err().map(|e| e.0)
}

/// A number as JavaScript's `String(n)` writes it.
pub fn js_number(n: f64) -> String {
    if n.is_nan() {
        return "NaN".into();
    }
    if n.is_infinite() {
        return if n > 0.0 { "Infinity" } else { "-Infinity" }.into();
    }
    if n == 0.0 {
        return "0".into();
    }
    let abs = n.abs();
    if (1e-6..1e21).contains(&abs) {
        // Rust's shortest round-trip form, as JS, without exponent in this range.
        let s = format!("{n}");
        return s;
    }
    // Exponent form: 1e+21, 1.5e-7.
    let s = format!("{n:e}");
    match s.split_once('e') {
        Some((m, e)) if !e.starts_with('-') => format!("{m}e+{e}"),
        _ => s,
    }
}

/// `Math.round`: halves go up (towards +∞), as in JavaScript.
pub fn js_round(x: f64) -> f64 {
    let f = x.floor();
    if x - f >= 0.5 { f + 1.0 } else { f }
}

fn is_blank(v: &FormulaValue) -> bool {
    matches!(v, V::Null) || matches!(v, V::Text(s) if s.is_empty())
}

fn to_num(v: &FormulaValue) -> Option<f64> {
    match v {
        V::Number(n) if n.is_finite() => Some(*n),
        V::Number(_) | V::Null => None,
        V::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
        V::Text(s) => {
            let t = s.trim();
            if t.is_empty() {
                return None;
            }
            js_parse_number(t).filter(|n| n.is_finite())
        }
    }
}

/// JavaScript's `Number(text)` for already-trimmed, non-empty text.
fn js_parse_number(t: &str) -> Option<f64> {
    if let Some(hex) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        return u64::from_str_radix(hex, 16).ok().map(|n| n as f64);
    }
    if t == "Infinity" || t == "+Infinity" {
        return Some(f64::INFINITY);
    }
    if t == "-Infinity" {
        return Some(f64::NEG_INFINITY);
    }
    // Rust accepts "inf", "nan" and "infinity"; JS does not.
    if t.chars()
        .any(|c| !(c.is_ascii_digit() || matches!(c, '.' | 'e' | 'E' | '+' | '-')))
    {
        return None;
    }
    t.parse().ok()
}

fn to_text(v: &FormulaValue) -> String {
    match v {
        V::Null => String::new(),
        V::Number(n) => js_number(js_round(n * 1e10) / 1e10),
        V::Text(s) => s.clone(),
        V::Bool(b) => b.to_string(),
    }
}

fn truthy(v: &FormulaValue) -> bool {
    !(matches!(v, V::Null | V::Bool(false))
        || matches!(v, V::Number(n) if *n == 0.0)
        || matches!(v, V::Text(s) if s.is_empty()))
}

fn num(v: f64) -> FormulaValue {
    if v.is_finite() { V::Number(v) } else { V::Null }
}

/// Compare text as `localeCompare` roughly does: case-insensitively first.
fn text_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    a.to_lowercase()
        .cmp(&b.to_lowercase())
        .then_with(|| b.cmp(a)) // lower case first, as ICU does
}

fn evaluate(n: &Node, prop: &mut dyn FnMut(&str) -> FormulaValue) -> FormulaValue {
    match n {
        Node::Lit(v) => v.clone(),
        Node::Prop(name) => prop(name),
        Node::Not(a) => V::Bool(!truthy(&evaluate(a, prop))),
        Node::Neg(a) => match to_num(&evaluate(a, prop)) {
            Some(x) => V::Number(-x),
            None => V::Null,
        },
        Node::Bin(op, a, b) => {
            if op == "and" {
                return V::Bool(truthy(&evaluate(a, prop)) && truthy(&evaluate(b, prop)));
            }
            if op == "or" {
                return V::Bool(truthy(&evaluate(a, prop)) || truthy(&evaluate(b, prop)));
            }
            let a = evaluate(a, prop);
            let b = evaluate(b, prop);
            match op.as_str() {
                "+" => {
                    if matches!(a, V::Text(_)) || matches!(b, V::Text(_)) {
                        return V::Text(to_text(&a) + &to_text(&b));
                    }
                    match (to_num(&a), to_num(&b)) {
                        (Some(x), Some(y)) => num(x + y),
                        _ => V::Null,
                    }
                }
                "-" | "*" | "/" | "%" => match (to_num(&a), to_num(&b)) {
                    (Some(x), Some(y)) => num(match op.as_str() {
                        "-" => x - y,
                        "*" => x * y,
                        "/" => x / y,
                        _ => x % y,
                    }),
                    _ => V::Null,
                },
                "==" | "!=" => {
                    let eq = if is_blank(&a) || is_blank(&b) {
                        is_blank(&a) && is_blank(&b)
                    } else {
                        match (to_num(&a), to_num(&b)) {
                            (Some(x), Some(y)) => x == y,
                            _ => to_text(&a) == to_text(&b),
                        }
                    };
                    V::Bool(if op == "==" { eq } else { !eq })
                }
                _ => {
                    if is_blank(&a) || is_blank(&b) {
                        return V::Null;
                    }
                    let c = match (to_num(&a), to_num(&b)) {
                        (Some(x), Some(y)) => {
                            x.partial_cmp(&y).unwrap_or(std::cmp::Ordering::Equal)
                        }
                        _ => text_cmp(&to_text(&a), &to_text(&b)),
                    };
                    use std::cmp::Ordering::*;
                    V::Bool(match op.as_str() {
                        "<" => c == Less,
                        "<=" => c != Greater,
                        ">" => c == Greater,
                        _ => c != Less,
                    })
                }
            }
        }
        Node::Call(name, args) => {
            let mut ev = |i: usize| evaluate(&args[i], prop);
            match name.as_str() {
                "if" => {
                    if truthy(&ev(0)) {
                        ev(1)
                    } else {
                        ev(2)
                    }
                }
                "concat" => V::Text((0..args.len()).map(|i| to_text(&ev(i))).collect()),
                "round" => {
                    let x = to_num(&ev(0));
                    let digits = if args.len() > 1 {
                        to_num(&ev(1)).unwrap_or(0.0)
                    } else {
                        0.0
                    };
                    let p = 10f64.powi(digits.trunc().clamp(0.0, 10.0) as i32);
                    x.map_or(V::Null, |x| V::Number(js_round(x * p) / p))
                }
                "floor" | "ceil" | "abs" => match to_num(&ev(0)) {
                    Some(x) => V::Number(match name.as_str() {
                        "floor" => x.floor(),
                        "ceil" => x.ceil(),
                        _ => x.abs(),
                    }),
                    None => V::Null,
                },
                "min" | "max" => {
                    let xs: Vec<f64> = (0..args.len()).filter_map(|i| to_num(&ev(i))).collect();
                    if xs.is_empty() {
                        V::Null
                    } else if name == "min" {
                        V::Number(xs.into_iter().fold(f64::INFINITY, f64::min))
                    } else {
                        V::Number(xs.into_iter().fold(f64::NEG_INFINITY, f64::max))
                    }
                }
                // JavaScript counts UTF-16 code units.
                "len" => V::Number(to_text(&ev(0)).encode_utf16().count() as f64),
                "lower" => V::Text(to_text(&ev(0)).to_lowercase()),
                "upper" => V::Text(to_text(&ev(0)).to_uppercase()),
                "contains" => {
                    let a = to_text(&ev(0)).to_lowercase();
                    let b = to_text(&ev(1)).to_lowercase();
                    V::Bool(a.contains(&b))
                }
                "empty" => V::Bool(is_blank(&ev(0))),
                "not" => V::Bool(!truthy(&ev(0))),
                "number" => to_num(&ev(0)).map_or(V::Null, V::Number),
                "text" => V::Text(to_text(&ev(0))),
                _ => V::Null,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(name: &str) -> FormulaValue {
        match name {
            "Price" => V::Number(12.5),
            "Qty" => V::Number(4.0),
            "Name" => V::Text("Lamp".into()),
            "Done" => V::Bool(true),
            "Code" => V::Text("7".into()),
            _ => V::Null,
        }
    }

    fn run(src: &str) -> FormulaValue {
        Formula::parse(src).unwrap().run(&mut row)
    }
    fn n(x: f64) -> FormulaValue {
        V::Number(x)
    }
    fn t(s: &str) -> FormulaValue {
        V::Text(s.into())
    }

    // The same cases as formula.test.ts.
    #[test]
    fn arithmetic_and_precedence() {
        assert_eq!(run(r#"prop("Price") * prop("Qty")"#), n(50.0));
        assert_eq!(run("1 + 2 * 3"), n(7.0));
        assert_eq!(run("(1 + 2) * 3"), n(9.0));
        assert_eq!(run("-2 * -3"), n(6.0));
        assert_eq!(run("7 % 4"), n(3.0));
        assert_eq!(run("1 / 0"), V::Null);
        assert_eq!(run(r#"prop("Notes") + 1"#), V::Null);
        assert_eq!(run(r#"prop("Code") * 2"#), n(14.0));
    }

    #[test]
    fn text() {
        assert_eq!(run(r#"prop("Name") + " x" + prop("Qty")"#), t("Lamp x4"));
        assert_eq!(
            run(r#"concat(prop("Name"), ": ", round(10 / 3, 2))"#),
            t("Lamp: 3.33")
        );
        assert_eq!(run(r#"upper(prop("Name"))"#), t("LAMP"));
        assert_eq!(run(r#"len("héllo")"#), n(5.0));
        assert_eq!(run(r#"contains(prop("Name"), "am")"#), V::Bool(true));
        assert_eq!(run(r#""a \"quoted\" word""#), t("a \"quoted\" word"));
    }

    #[test]
    fn logic() {
        assert_eq!(run(r#"if(prop("Done"), "✓", "…")"#), t("✓"));
        assert_eq!(
            run(r#"prop("Qty") >= 4 and not empty(prop("Name"))"#),
            V::Bool(true)
        );
        assert_eq!(
            run(r#"prop("Qty") > 4 || prop("Done") == false"#),
            V::Bool(false)
        );
        assert_eq!(run(r#"empty(prop("Notes"))"#), V::Bool(true));
        assert_eq!(run(r#"prop("Notes") == empty"#), V::Bool(true));
        assert_eq!(run("not true"), V::Bool(false));
        assert_eq!(run(r#""b" > "a""#), V::Bool(true));
        assert_eq!(run("max(3, 9, 2) - min(4, 1)"), n(8.0));
    }

    #[test]
    fn lists_the_fields_it_reads() {
        let f = Formula::parse(r#"prop("A") + if(prop("B"), 1, prop("C"))"#).unwrap();
        assert_eq!(f.props, ["A", "B", "C"]);
    }

    #[test]
    fn errors_are_messages_for_people() {
        let e = |s: &str| formula_error(s);
        assert_eq!(e("").as_deref(), Some("The formula is empty"));
        assert_eq!(e("1 +").as_deref(), Some("The formula ends too early"));
        assert_eq!(e("foo(1)").as_deref(), Some("Unknown function \"foo\""));
        assert_eq!(e("round()").as_deref(), Some("round() takes 1 to 2 values"));
        assert!(e("prop(Price)").unwrap().contains("Unknown function"));
        assert!(e("prop(1)").unwrap().contains("field name in quotes"));
        assert_eq!(
            e("\"open").as_deref(),
            Some("Text is missing its closing quote")
        );
        assert_eq!(e("(1 + 2").as_deref(), Some("Expected \")\""));
        assert_eq!(e("1 2").as_deref(), Some("Unexpected \"2\""));
        assert_eq!(e("2 * $").as_deref(), Some("Unexpected \"$\""));
        assert_eq!(e("prop(\"A\") * 2"), None);
    }

    #[test]
    fn numbers_print_and_round_as_in_javascript() {
        assert_eq!(js_number(4.0), "4");
        assert_eq!(js_number(12.5), "12.5");
        assert_eq!(js_number(0.1 + 0.2), "0.30000000000000004");
        assert_eq!(js_number(1e21), "1e+21");
        assert_eq!(js_round(2.5), 3.0);
        assert_eq!(js_round(-2.5), -2.0);
        assert_eq!(js_round(0.49999999999999994), 0.0);
        assert_eq!(run("round(-2.5)"), n(-2.0));
        assert_eq!(run("0.1 + 0.2 + \"\""), t("0.3"));
        assert_eq!(run("number(\"0x10\")"), n(16.0));
        assert_eq!(run("number(\"inf\")"), V::Null);
    }
}
