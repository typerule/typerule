//! GraphQL's syntax, as much as a generator needs: the operations and fragments of a document
//! (the queries a connector sends) and the types of a schema written in SDL. Values (arguments,
//! defaults) are skipped: they do not change the shape of an answer.

#[derive(Clone, Debug, PartialEq)]
enum Tok {
    Name(String),
    Punct(char),
    Spread,
    Str,
    Num,
}

struct Lexer<'t> {
    text: &'t str,
    toks: Vec<(Tok, usize, usize)>,
}

fn line_of(text: &str, at: usize) -> usize {
    text[..at.min(text.len())].matches('\n').count() + 1
}

fn lex(text: &str) -> Result<Vec<(Tok, usize, usize)>, String> {
    let b = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        let start = i;
        match c {
            b' ' | b'\t' | b'\n' | b'\r' | b',' => i += 1,
            0xEF if text[i..].starts_with('\u{feff}') => i += 3,
            b'#' => {
                while i < b.len() && b[i] != b'\n' {
                    i += 1;
                }
            }
            b'.' if text[i..].starts_with("...") => {
                i += 3;
                out.push((Tok::Spread, start, i));
            }
            b'"' if text[i..].starts_with("\"\"\"") => {
                i += 3;
                loop {
                    if i >= b.len() {
                        return Err(format!(
                            "line {}: a block string without its end",
                            line_of(text, start)
                        ));
                    }
                    if text[i..].starts_with("\\\"\"\"") {
                        i += 4;
                    } else if text[i..].starts_with("\"\"\"") {
                        i += 3;
                        break;
                    } else {
                        i += 1;
                    }
                }
                out.push((Tok::Str, start, i));
            }
            b'"' => {
                i += 1;
                loop {
                    match b.get(i) {
                        None | Some(b'\n') => {
                            return Err(format!(
                                "line {}: a string without its end",
                                line_of(text, start)
                            ))
                        }
                        Some(b'\\') => i += 2,
                        Some(b'"') => {
                            i += 1;
                            break;
                        }
                        _ => i += 1,
                    }
                }
                out.push((Tok::Str, start, i));
            }
            b'-' | b'0'..=b'9' => {
                i += 1;
                while i < b.len()
                    && (b[i].is_ascii_alphanumeric() || matches!(b[i], b'.' | b'+' | b'-'))
                {
                    i += 1;
                }
                out.push((Tok::Num, start, i));
            }
            b'_' | b'a'..=b'z' | b'A'..=b'Z' => {
                while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
                    i += 1;
                }
                out.push((Tok::Name(text[start..i].to_string()), start, i));
            }
            b'!' | b'$' | b'&' | b'(' | b')' | b':' | b'=' | b'@' | b'[' | b']' | b'{' | b'|'
            | b'}' => {
                i += 1;
                out.push((Tok::Punct(c as char), start, i));
            }
            _ => {
                let ch = text[i..].chars().next().unwrap_or('?'); // fallback: i is inside the text
                return Err(format!(
                    "line {}: `{ch}` is not GraphQL",
                    line_of(text, start)
                ));
            }
        }
    }
    Ok(out)
}

#[derive(Clone, Debug, PartialEq)]
pub enum TypeRef {
    Named(String),
    List(Box<TypeRef>),
    NonNull(Box<TypeRef>),
}

#[derive(Clone, Debug)]
pub enum Sel {
    Field {
        alias: Option<String>,
        name: String,
        /// `@include` or `@skip`: the field may be missing
        conditional: bool,
        sels: Vec<Sel>,
    },
    Spread {
        name: String,
        conditional: bool,
    },
    Inline {
        on: Option<String>,
        conditional: bool,
        sels: Vec<Sel>,
    },
}

pub struct Operation {
    pub kind: String,
    pub name: Option<String>,
    /// (name, type, has a default)
    pub vars: Vec<(String, TypeRef, bool)>,
    pub sels: Vec<Sel>,
    pub span: (usize, usize),
}

pub struct Fragment {
    pub name: String,
    pub on: String,
    pub sels: Vec<Sel>,
    pub span: (usize, usize),
}

#[derive(Default)]
pub struct Executable {
    pub ops: Vec<Operation>,
    pub frags: Vec<Fragment>,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    Scalar,
    Object,
    Interface,
    Union,
    Enum,
    Input,
}

pub struct TypeDef {
    pub kind: Kind,
    pub name: String,
    /// fields of an object or an interface, input fields: (name, type, has a default)
    pub fields: Vec<(String, TypeRef, bool)>,
    pub values: Vec<String>,
}

#[derive(Default)]
pub struct Sdl {
    pub types: Vec<TypeDef>,
    pub query: Option<String>,
    pub mutation: Option<String>,
}

struct P<'t> {
    lx: Lexer<'t>,
    pos: usize,
}

impl<'t> P<'t> {
    fn peek(&self) -> Option<&Tok> {
        self.lx.toks.get(self.pos).map(|t| &t.0)
    }
    fn at(&self) -> usize {
        self.lx
            .toks
            .get(self.pos)
            .map(|t| t.1)
            .unwrap_or(self.lx.text.len())
    }
    fn end_of_last(&self) -> usize {
        self.pos
            .checked_sub(1)
            .and_then(|i| self.lx.toks.get(i))
            .map(|t| t.2)
            .unwrap_or(0)
    }
    fn err<T>(&self, what: &str) -> Result<T, String> {
        let found = match self.peek() {
            Some(Tok::Name(n)) => format!("`{n}`"),
            Some(Tok::Punct(c)) => format!("`{c}`"),
            Some(Tok::Spread) => "`...`".into(),
            Some(Tok::Str) => "a string".into(),
            Some(Tok::Num) => "a number".into(),
            None => "the end".into(),
        };
        Err(format!(
            "line {}: {what} was expected, not {found}",
            line_of(self.lx.text, self.at())
        ))
    }
    fn is(&self, c: char) -> bool {
        self.peek() == Some(&Tok::Punct(c))
    }
    fn eat(&mut self, c: char) -> bool {
        if self.is(c) {
            self.pos += 1;
            true
        } else {
            false
        }
    }
    fn expect(&mut self, c: char) -> Result<(), String> {
        if self.eat(c) {
            Ok(())
        } else {
            self.err(&format!("`{c}`"))
        }
    }
    fn name(&mut self) -> Result<String, String> {
        match self.peek() {
            Some(Tok::Name(n)) => {
                let n = n.clone();
                self.pos += 1;
                Ok(n)
            }
            _ => self.err("a name"),
        }
    }
    fn is_name(&self, w: &str) -> bool {
        matches!(self.peek(), Some(Tok::Name(n)) if n == w)
    }
    fn skip_strings(&mut self) {
        while self.peek() == Some(&Tok::Str) {
            self.pos += 1;
        }
    }

    /// A value, skipped: its tokens, nested lists and objects included.
    fn value(&mut self) -> Result<(), String> {
        match self.peek() {
            Some(Tok::Punct('$')) => {
                self.pos += 1;
                self.name().map(|_| ())
            }
            Some(Tok::Punct('[')) => {
                self.pos += 1;
                while !self.eat(']') {
                    if self.peek().is_none() {
                        return self.err("`]`");
                    }
                    self.value()?;
                }
                Ok(())
            }
            Some(Tok::Punct('{')) => {
                self.pos += 1;
                while !self.eat('}') {
                    self.name()?;
                    self.expect(':')?;
                    self.value()?;
                }
                Ok(())
            }
            Some(Tok::Name(_) | Tok::Str | Tok::Num) => {
                self.pos += 1;
                Ok(())
            }
            _ => self.err("a value"),
        }
    }

    fn arguments(&mut self) -> Result<(), String> {
        if self.eat('(') {
            while !self.eat(')') {
                self.name()?;
                self.expect(':')?;
                self.value()?;
            }
        }
        Ok(())
    }

    /// Directives: whether one makes the selection conditional.
    fn directives(&mut self) -> Result<bool, String> {
        let mut conditional = false;
        while self.eat('@') {
            let n = self.name()?;
            conditional |= n == "include" || n == "skip";
            self.arguments()?;
        }
        Ok(conditional)
    }

    fn type_ref(&mut self) -> Result<TypeRef, String> {
        let t = if self.eat('[') {
            let inner = self.type_ref()?;
            self.expect(']')?;
            TypeRef::List(Box::new(inner))
        } else {
            TypeRef::Named(self.name()?)
        };
        Ok(if self.eat('!') {
            TypeRef::NonNull(Box::new(t))
        } else {
            t
        })
    }

    fn selections(&mut self) -> Result<Vec<Sel>, String> {
        self.expect('{')?;
        let mut out = Vec::new();
        while !self.eat('}') {
            if self.peek() == Some(&Tok::Spread) {
                self.pos += 1;
                if self.is_name("on") {
                    self.pos += 1;
                    let on = Some(self.name()?);
                    let conditional = self.directives()?;
                    let sels = self.selections()?;
                    out.push(Sel::Inline {
                        on,
                        conditional,
                        sels,
                    });
                } else if self.is('@') || self.is('{') {
                    let conditional = self.directives()?;
                    let sels = self.selections()?;
                    out.push(Sel::Inline {
                        on: None,
                        conditional,
                        sels,
                    });
                } else {
                    let name = self.name()?;
                    let conditional = self.directives()?;
                    out.push(Sel::Spread { name, conditional });
                }
                continue;
            }
            let first = self.name()?;
            let (alias, name) = if self.eat(':') {
                (Some(first), self.name()?)
            } else {
                (None, first)
            };
            self.arguments()?;
            let conditional = self.directives()?;
            let sels = if self.is('{') {
                self.selections()?
            } else {
                Vec::new()
            };
            out.push(Sel::Field {
                alias,
                name,
                conditional,
                sels,
            });
        }
        Ok(out)
    }
}

fn parser(text: &str) -> Result<P<'_>, String> {
    Ok(P {
        lx: Lexer {
            text,
            toks: lex(text)?,
        },
        pos: 0,
    })
}

/// The operations and fragments of a document.
pub fn executable(text: &str) -> Result<Executable, String> {
    let mut p = parser(text)?;
    let mut doc = Executable::default();
    while p.peek().is_some() {
        let start = p.at();
        if p.is('{') {
            let sels = p.selections()?;
            doc.ops.push(Operation {
                kind: "query".into(),
                name: None,
                vars: Vec::new(),
                sels,
                span: (start, p.end_of_last()),
            });
            continue;
        }
        let word = p.name()?;
        match word.as_str() {
            "query" | "mutation" | "subscription" => {
                let name = match p.peek() {
                    Some(Tok::Name(_)) => Some(p.name()?),
                    _ => None,
                };
                let mut vars = Vec::new();
                if p.eat('(') {
                    while !p.eat(')') {
                        p.expect('$')?;
                        let v = p.name()?;
                        p.expect(':')?;
                        let t = p.type_ref()?;
                        let default = p.eat('=');
                        if default {
                            p.value()?;
                        }
                        p.directives()?;
                        vars.push((v, t, default));
                    }
                }
                p.directives()?;
                let sels = p.selections()?;
                doc.ops.push(Operation {
                    kind: word,
                    name,
                    vars,
                    sels,
                    span: (start, p.end_of_last()),
                });
            }
            "fragment" => {
                let name = p.name()?;
                if !p.is_name("on") {
                    return p.err("`on`");
                }
                p.pos += 1;
                let on = p.name()?;
                p.directives()?;
                let sels = p.selections()?;
                doc.frags.push(Fragment {
                    name,
                    on,
                    sels,
                    span: (start, p.end_of_last()),
                });
            }
            _ => {
                p.pos -= 1;
                return p.err("`query`, `mutation`, `subscription` or `fragment`");
            }
        }
    }
    Ok(doc)
}

impl<'t> P<'t> {
    /// `(a: T = v @d, …)` of a field or a directive: skipped.
    fn argument_defs(&mut self) -> Result<(), String> {
        if self.eat('(') {
            while !self.eat(')') {
                self.skip_strings();
                self.name()?;
                self.expect(':')?;
                self.type_ref()?;
                if self.eat('=') {
                    self.value()?;
                }
                self.directives()?;
            }
        }
        Ok(())
    }

    /// `{ a: T, … }` of a type or an input: (name, type, has a default).
    fn field_defs(&mut self, input: bool) -> Result<Vec<(String, TypeRef, bool)>, String> {
        let mut out = Vec::new();
        if !self.eat('{') {
            return Ok(out);
        }
        while !self.eat('}') {
            self.skip_strings();
            let n = self.name()?;
            if !input {
                self.argument_defs()?;
            }
            self.expect(':')?;
            let t = self.type_ref()?;
            let default = self.eat('=');
            if default {
                self.value()?;
            }
            self.directives()?;
            out.push((n, t, default));
        }
        Ok(out)
    }

    fn type_def(&mut self, word: &str, sdl: &mut Sdl) -> Result<(), String> {
        let name = self.name()?;
        let mut def = TypeDef {
            kind: Kind::Scalar,
            name,
            fields: Vec::new(),
            values: Vec::new(),
        };
        match word {
            "scalar" => {
                self.directives()?;
            }
            "type" | "interface" => {
                def.kind = if word == "type" {
                    Kind::Object
                } else {
                    Kind::Interface
                };
                if self.is_name("implements") {
                    self.pos += 1;
                    self.eat('&');
                    self.name()?;
                    while self.eat('&') {
                        self.name()?;
                    }
                }
                self.directives()?;
                def.fields = self.field_defs(false)?;
            }
            "input" => {
                def.kind = Kind::Input;
                self.directives()?;
                def.fields = self.field_defs(true)?;
            }
            "union" => {
                def.kind = Kind::Union;
                self.directives()?;
                if self.eat('=') {
                    self.eat('|');
                    self.name()?;
                    while self.eat('|') {
                        self.name()?;
                    }
                }
            }
            _ => {
                def.kind = Kind::Enum;
                self.directives()?;
                if self.eat('{') {
                    while !self.eat('}') {
                        self.skip_strings();
                        def.values.push(self.name()?);
                        self.directives()?;
                    }
                }
            }
        }
        // `extend type X { … }` adds to the X declared before it
        if let Some(t) = sdl.types.iter_mut().find(|t| t.name == def.name) {
            t.fields.extend(def.fields);
            t.values.extend(def.values);
        } else {
            sdl.types.push(def);
        }
        Ok(())
    }
}

/// The types of a schema written in SDL.
pub fn sdl(text: &str) -> Result<Sdl, String> {
    let mut p = parser(text)?;
    let mut out = Sdl::default();
    while p.peek().is_some() {
        p.skip_strings();
        let mut word = p.name()?;
        if word == "extend" {
            word = p.name()?;
        }
        match word.as_str() {
            "schema" => {
                p.directives()?;
                p.expect('{')?;
                while !p.eat('}') {
                    let op = p.name()?;
                    p.expect(':')?;
                    let t = p.name()?;
                    match op.as_str() {
                        "query" => out.query = Some(t),
                        "mutation" => out.mutation = Some(t),
                        _ => {}
                    }
                }
            }
            "directive" => {
                p.expect('@')?;
                p.name()?;
                p.argument_defs()?;
                if p.is_name("repeatable") {
                    p.pos += 1;
                }
                if !p.is_name("on") {
                    return p.err("`on`");
                }
                p.pos += 1;
                p.eat('|');
                p.name()?;
                while p.eat('|') {
                    p.name()?;
                }
            }
            "scalar" | "type" | "interface" | "input" | "union" | "enum" => {
                p.type_def(&word, &mut out)?;
            }
            _ => {
                p.pos -= 1;
                return p.err("a definition (`type`, `input`, `enum`, `scalar`, …)");
            }
        }
    }
    Ok(out)
}
