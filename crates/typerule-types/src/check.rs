//! The checker proper. See lib.rs for what it proves.

use crate::ty::{either, Fact, Num, Refine, Unit, T};
use std::collections::{HashMap, HashSet};
use typerule_ir::*;
use typerule_sema::{Diagnostic, Severity};

/// Untyped formulas whose types the checker infers one inside another: deeper chains must
/// declare a type on the way.
pub const MAX_FORMULA_CHAIN: usize = 64;

mod documents;
mod files;
mod formats;
mod maps;
mod requests;
mod retention;
mod stdlib;

pub fn check_model(model: &Model) -> Vec<Diagnostic> {
    analyze_model(model).diagnostics
}

/// A field of an entity or ledger (`("Invoice", "total")`), or `("metric", name)`.
pub type Node = (String, String);

/// Everything the checker learned besides errors: who reads and who writes each field.
#[derive(Clone, Default, Debug)]
pub struct Report {
    pub diagnostics: Vec<Diagnostic>,
    /// formula / ledger column / metric → the fields it reads
    pub reads: HashMap<Node, Vec<(Node, Span)>>,
    /// field → places that assign it (`action Invoice.post`, `reaction …`)
    pub writes: HashMap<Node, Vec<(String, Span)>>,
    /// type of every field and formula, relative to its own record
    pub field_types: HashMap<Node, T>,
    /// type of every `sum(…)` of amounts, quantities or prices, by the span of the call (the
    /// zero of an empty sum), and of every `0` written for one (`x ?? 0`, `a if c else 0`);
    /// units are paths in the scope of the call or of the `0`
    pub sum_types: HashMap<Span, T>,
    /// every member of a record named in the code (`o.total`, `o.confirm()`), by the span of
    /// its name: find references and rename in the editor
    pub accesses: Vec<(Span, Node)>,
    /// the type of the value before every `.name` (`product.price`, `lines.sum(…)`), by the
    /// span of the name, known member or not: what the editor offers after a `.`
    pub receivers: Vec<(Span, T)>,
    /// the record of the rows of every `rows.csv()` and `rows.fixed()`, by the span of the
    /// method: the header of an empty list (`Model::row_records`)
    pub row_records: HashMap<Span, String>,
    /// the expressions whose type the checker does not know, though it reported no error
    /// there, innermost first, with the kind of expression: where a wrong program could pass
    pub unknowns: Vec<(Span, String)>,
}

pub fn analyze_model(model: &Model) -> Report {
    let mut c = Checker::new(model);
    c.run();
    let mut field_types = HashMap::new();
    for e in &model.entities {
        for f in &e.fields {
            let t = if let Some(ty) = &f.ty {
                c.entity = Some(e);
                let t = c.decl_ty_field(ty, f.per_company);
                c.entity = None;
                t
            } else if f.formula.is_some() {
                c.formula_type(e, f)
            } else {
                continue;
            };
            field_types.insert((e.name.clone(), f.name.clone()), t);
        }
    }
    c.diags.sort_by_key(|d| (d.file, d.range.start()));
    c.diags
        .dedup_by(|a, b| a.file == b.file && a.range == b.range && a.message == b.message);
    for v in c.reads.values_mut() {
        v.dedup_by(|a, b| a.0 == b.0);
    }
    c.accesses.sort_by_key(|(s, _)| (s.file, s.range.start()));
    c.accesses.dedup();
    Report {
        diagnostics: c.diags,
        reads: c.reads,
        writes: c.writes,
        field_types,
        sum_types: c.sum_types,
        row_records: c.row_records,
        accesses: c.accesses,
        receivers: c.receivers,
        unknowns: innermost(c.unknowns),
    }
}

/// The unknowns that do not merely contain another one: where the type was lost.
fn innermost(mut v: Vec<(Span, String)>) -> Vec<(Span, String)> {
    v.sort_by_key(|(s, _)| (s.file, s.range.start(), std::cmp::Reverse(s.range.end())));
    v.dedup_by(|a, b| a.0 == b.0);
    let all = v.clone();
    v.retain(|(s, _)| {
        !all.iter()
            .any(|(o, _)| o != s && o.file == s.file && s.range.contains_range(o.range))
    });
    v
}

fn expr_kind(e: &Expr) -> String {
    let s = match &e.kind {
        ExprKind::Call { callee, .. } => {
            return match &callee.kind {
                ExprKind::Name(n) => format!("call {n}()"),
                ExprKind::Field { name, .. } => format!("method .{name}()"),
                _ => "call".into(),
            }
        }
        ExprKind::Field { name, .. } => return format!("field .{name}"),
        ExprKind::Name(n) => return format!("name {n}"),
        ExprKind::Lit(_) => "literal",
        ExprKind::SelfRef => "self",
        ExprKind::Index { .. } => "index",
        ExprKind::Unary { .. } => "unary",
        ExprKind::Binary { .. } => "binary",
        ExprKind::If { .. } => "if",
        ExprKind::Lambda { .. } => "lambda",
        ExprKind::Match { .. } => "match",
        ExprKind::Block(_) => "block",
        ExprKind::When(_) => "when",
        ExprKind::Error => "error",
        _ => "other",
    };
    s.into()
}

#[derive(Clone)]
struct Local {
    ty: T,
    /// Locally defined function (`fn line(...)` inside a reaction).
    func: Option<FnDef>,
}

struct Checker<'m> {
    m: &'m Model,
    diags: Vec<Diagnostic>,
    /// unit code → category
    units: HashMap<String, String>,
    /// units whose scale does not start at zero (temperatures): converted with `.to()`, never
    /// added to one another
    offsets: HashSet<String>,
    currencies: HashSet<String>,
    scopes: Vec<HashMap<String, Local>>,
    /// collection facts for lambda parameters
    facts: HashMap<String, Vec<Fact>>,
    entity: Option<&'m Entity>,
    /// inside a `per company` member: bare `company` is the company being computed
    company_ctx: bool,
    in_formula: bool,
    /// how many `for` loops the statement being checked is in (`break`, `continue`)
    loops: usize,
    in_fstring: usize,
    /// What the tests around an expression proved of the values at these paths: after
    /// `if x != none:`, `x` is not none; after `if o.state in [Draft, Open]:`, `o.state` is
    /// one of those.
    narrowed: Vec<(Vec<String>, Refine)>,
    /// The type of a value that is not at a path (`lines.first()`), by the name its units are
    /// rebased on (`#<offset>`)
    pseudo: HashMap<String, T>,
    /// The next `match`/`if`/`when` is a statement: its branches give no value, so they
    /// need not be of one type.
    discard_next: bool,
    fn_ret: Option<T>,
    group_key: Option<T>,
    fixture_scopes: HashMap<String, HashMap<String, Local>>,
    /// formula types being inferred (cycle guard) and cache
    formula_cache: HashMap<(String, String), T>,
    in_progress: HashSet<(String, String)>,
    /// node whose dependencies are being recorded
    current: Option<Node>,
    /// description of the code being checked, for `writes`
    context: String,
    reads: HashMap<Node, Vec<(Node, Span)>>,
    writes: HashMap<Node, Vec<(String, Span)>>,
    sum_types: HashMap<Span, T>,
    accesses: Vec<(Span, Node)>,
    receivers: Vec<(Span, T)>,
    /// `rows.csv()`, `rows.fixed()` → the record of the rows (`Report::row_records`)
    row_records: HashMap<Span, String>,
    /// expressions typed `Unknown` without an error (`Report::unknowns`)
    unknowns: Vec<(Span, String)>,
    /// the types of the constants declared without one, by name
    const_types: HashMap<String, T>,
    /// formulas without a type that depend on themselves (`Bom.unit_cost` through its lines)
    cyclic: HashMap<(String, String), Span>,
    /// untyped formulas reached through a chain of untyped formulas too long to follow
    too_deep: HashMap<(String, String), Span>,
    /// checking the posting of an entity to this ledger (`post to`)
    in_post: Option<String>,
}

/// The statements and expressions that write, in a block and the blocks in it: an
/// assignment of a field, an `emit`, a `delete`, `erase` or `restore`, a record created
/// (`Order(…)`, not a value of a `record`), an action run (`o.confirm()`).
fn writes(m: &Model, stmts: &[Stmt], out: &mut Vec<Span>) {
    fn expr(m: &Model, e: &Expr, out: &mut Vec<Span>) {
        match &e.kind {
            ExprKind::Call { callee, .. } => match &callee.kind {
                ExprKind::Name(n)
                    if m.entity(n).is_some_and(|x| {
                        x.kind != EntityKind::Record && x.kind != EntityKind::Trait
                    }) && m.function(n).is_none() =>
                {
                    out.push(e.span)
                }
                ExprKind::Field { name, .. }
                    if m.entities.iter().any(|x| {
                        x.actions.iter().any(|a| &a.name == name)
                            || x.flows.iter().any(|f| {
                                f.transitions.iter().any(|t| t.by.as_deref() == Some(name))
                            })
                    }) && !m
                        .entities
                        .iter()
                        .any(|x| x.methods.iter().any(|f| &f.name == name)) =>
                {
                    out.push(e.span)
                }
                _ => {}
            },
            ExprKind::Block(stmts) => writes(m, stmts, out),
            _ => {}
        }
        e.for_each_child(&mut |c| expr(m, c, out));
    }
    for s in stmts {
        match &s.kind {
            StmtKind::Emit(_)
            | StmtKind::Delete(_)
            | StmtKind::Restore(_)
            | StmtKind::Erase { .. } => out.push(s.span),
            // a local variable may change; a field may not
            StmtKind::Assign { target, value, .. } => {
                if !matches!(&target.kind, ExprKind::Name(_)) {
                    out.push(s.span);
                }
                expr(m, value, out);
            }
            StmtKind::If {
                cond,
                then,
                otherwise,
                ..
            } => {
                expr(m, cond, out);
                writes(m, then, out);
                if let Some(e) = otherwise {
                    writes(m, e, out);
                }
            }
            StmtKind::For { iter, body, .. } => {
                expr(m, iter, out);
                writes(m, body, out)
            }
            StmtKind::Let { value, .. } | StmtKind::Expr(value) | StmtKind::Fail(value) => {
                expr(m, value, out)
            }
            StmtKind::Return(Some(v)) => expr(m, v, out),
            StmtKind::Require { cond, .. } => expr(m, cond, out),
            _ => {}
        }
    }
}

/// The types of the language, besides text: no record or enum may take their names.
const LANGUAGE_TYPES: &[&str] = &[
    "Int",
    "Decimal",
    "Percent",
    "Bool",
    "Date",
    "DateTime",
    "Duration",
    "DateRange",
    "YearMonth",
    "Role",
    "Money",
    "Price",
    "Qty",
    "Exact",
];

const TEXT_TYPES: &[&str] = &[
    "Text",
    "Code",
    "Email",
    "Phone",
    "VatNumber",
    "Barcode",
    "File",
];

/// `a` or `an` before a word of a message: `an Invoice`, `a Unit`, `an argument`.
pub(crate) fn article(word: &str) -> &'static str {
    let w = word.trim_start_matches('`').to_ascii_lowercase();
    // a vowel said as a consonant: `a Unit`, `a User`, `a Euro`
    let sounded = ["uni", "use", "usu", "eu", "one"]
        .iter()
        .any(|p| w.starts_with(p));
    if w.starts_with(['a', 'e', 'i', 'o', 'u']) && !sounded {
        "an"
    } else {
        "a"
    }
}

impl<'m> Checker<'m> {
    fn new(m: &'m Model) -> Checker<'m> {
        let mut c = Checker {
            m,
            diags: Vec::new(),
            units: HashMap::new(),
            offsets: HashSet::new(),
            currencies: HashSet::new(),
            scopes: vec![Default::default()],
            facts: HashMap::new(),
            entity: None,
            company_ctx: false,
            in_formula: false,
            loops: 0,
            in_fstring: 0,
            narrowed: Vec::new(),
            pseudo: HashMap::new(),
            discard_next: false,
            fn_ret: None,
            group_key: None,
            fixture_scopes: HashMap::new(),
            formula_cache: HashMap::new(),
            in_progress: HashSet::new(),
            current: None,
            context: String::new(),
            reads: HashMap::new(),
            writes: HashMap::new(),
            sum_types: HashMap::new(),
            accesses: Vec::new(),
            receivers: Vec::new(),
            row_records: HashMap::new(),
            in_post: None,
            unknowns: Vec::new(),
            const_types: HashMap::new(),
            cyclic: HashMap::new(),
            too_deep: HashMap::new(),
        };
        c.collect_units();
        c
    }

    /// `name` of a record of type `base` written at the end of `span`.
    fn record_access(&mut self, base: &T, name: &str, span: Span) {
        let end = span.range.end();
        let len = typerule_syntax::TextSize::from(name.len() as u32);
        if end >= span.range.start() + len {
            self.receivers.push((
                Span {
                    file: span.file,
                    range: typerule_syntax::TextRange::new(end - len, end),
                },
                base.clone(),
            ));
        }
        let T::Ent(en) = base else { return };
        let Some(e) = self.m.entity(en) else { return };
        let known = self.m.find_field(e, name).is_some()
            || e.actions.iter().any(|a| a.name == name)
            || e.methods.iter().any(|f| f.name == name)
            || self.is_flow_action(e, name);
        let end = span.range.end();
        let len = typerule_syntax::TextSize::from(name.len() as u32);
        if known && end >= span.range.start() + len {
            let range = typerule_syntax::TextRange::new(end - len, end);
            self.accesses.push((
                Span {
                    file: span.file,
                    range,
                },
                (en.clone(), name.to_string()),
            ));
        }
    }

    fn record_read(&mut self, entity: &str, field: &str, span: Span) {
        if let Some(cur) = self.current.clone() {
            let node = (entity.to_string(), field.to_string());
            if self
                .reads
                .get(&cur)
                .is_none_or(|v| !v.iter().any(|(n, _)| *n == node))
            {
                self.reads.entry(cur).or_default().push((node, span));
            }
        }
    }

    fn record_write(&mut self, entity: &str, field: &str, span: Span) {
        let ctx = self.context.clone();
        self.writes
            .entry((entity.to_string(), field.to_string()))
            .or_default()
            .push((ctx, span));
    }

    fn error(&mut self, span: Span, message: impl Into<String>) {
        self.diags.push(Diagnostic {
            file: span.file,
            range: span.range,
            severity: Severity::Error,
            message: message.into(),
        });
    }

    // ---- seeds: units and currencies ------------------------------------------------------

    fn collect_units(&mut self) {
        // the categories of every seed: a seed adds units to one of another seed by its name
        // (`category=UomCategory.single(c => c.name == "Weight")`)
        let mut known: HashSet<String> = HashSet::new();
        for seed in &self.m.seeds {
            for s in &seed.body {
                if let StmtKind::Let { value, .. } = &s.kind {
                    if let Some(("UomCategory", args)) = call_parts(value) {
                        known.extend(str_arg(args, "name"));
                    }
                }
            }
        }
        for seed in &self.m.seeds {
            let mut cats: HashMap<String, String> = HashMap::new();
            for s in &seed.body {
                match &s.kind {
                    StmtKind::Let { name, value, .. } => {
                        match call_parts(value) {
                            Some(("UomCategory", args)) => {
                                if let Some(n) = str_arg(args, "name") {
                                    cats.insert(name.clone(), n);
                                }
                            }
                            // `let weight = UomCategory.single(c => c.name == "Weight")`
                            _ => {
                                if let Some(n) = named_category(value, &known) {
                                    cats.insert(name.clone(), n);
                                }
                            }
                        }
                    }
                    StmtKind::Expr(e) => {
                        if let Some((callee, args)) = call_parts(e) {
                            let code = str_arg(args, "code");
                            match (callee, code) {
                                ("Uom", Some(code)) => {
                                    let cat = args
                                        .iter()
                                        .find(|a| a.name.as_deref() == Some("category"))
                                        .and_then(|a| match &a.value.kind {
                                            ExprKind::Name(v) => cats.get(v).cloned(),
                                            _ => named_category(&a.value, &known),
                                        })
                                        .unwrap_or_default();
                                    // a scale that does not start at zero (`degC`, `degF`)
                                    let offset = args.iter().any(|a| {
                                        a.name.as_deref() == Some("offset")
                                            && !matches!(&a.value.kind, ExprKind::Lit(Lit::Number(n)) if n.trim_start_matches(['0', '.']).is_empty())
                                    });
                                    if offset {
                                        self.offsets.insert(code.clone());
                                    }
                                    self.units.insert(code, cat);
                                }
                                ("Currency", Some(code)) => {
                                    self.currencies.insert(code);
                                }
                                _ => {}
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    fn is_duration_unit(u: &str) -> bool {
        crate::duration_unit(u).is_some()
    }

    // ---- driver -----------------------------------------------------------------------

    fn run(&mut self) {
        let m = self.m;
        for (span, message) in &m.errors {
            self.error(*span, message.clone());
        }
        // a record or an enum named as a type of the language would never be read: `Price`
        // in a type is the price, `Price(…)` builds one
        let named: Vec<(&str, Span)> = m
            .entities
            .iter()
            .map(|e| (e.name.as_str(), e.span))
            .chain(m.enums.iter().map(|e| (e.name.as_str(), e.span)))
            .collect();
        for (name, span) in named {
            if TEXT_TYPES.contains(&name) || LANGUAGE_TYPES.contains(&name) {
                self.error(
                    span,
                    format!("`{name}` is a type of the language: give it another name"),
                );
            }
        }
        for e in &m.entities {
            self.check_entity(e);
        }
        for en in &m.enums {
            self.check_enum_format(en);
        }
        for f in &m.fns {
            self.entity = None;
            self.context = format!("fn {}", f.name);
            // a function of the program named as one of the language would replace it
            // everywhere, the calls of the standard library included
            if !f.builtin && RESERVED_FNS.contains(&f.name.as_str()) {
                self.error(
                    f.span,
                    format!(
                        "`{}` is a builtin function of the language: give this function another name",
                        f.name
                    ),
                );
            }
            self.check_fn(f);
        }
        for c in &m.consts {
            self.context = format!("const {}", c.name);
            let t = self.infer(&c.value);
            if let Some(ty) = &c.ty {
                let d = self.decl_ty(ty, &["self".into()]);
                self.assign(&d, &t, c.value.span, "constant");
            }
        }
        self.context = String::new();
        let mut cyclic: Vec<_> = std::mem::take(&mut self.cyclic).into_iter().collect();
        cyclic.sort_by_key(|(_, s)| (s.file, s.range.start()));
        for ((ent, field), span) in cyclic {
            self.error(
                span,
                format!("`{ent}.{field}` depends on itself (through the formulas it reads), so its type cannot come from its value: declare it, `{field}: T = …`"),
            );
        }
        let mut deep: Vec<_> = std::mem::take(&mut self.too_deep).into_iter().collect();
        deep.sort_by_key(|(_, s)| (s.file, s.range.start()));
        for ((ent, field), span) in deep {
            self.error(
                span,
                format!("`{ent}.{field}` is reached through more than {MAX_FORMULA_CHAIN} formulas without a declared type: declare its type, `{field}: T = …`"),
            );
        }
        self.check_outbounds();
        self.check_inbounds();
        self.check_endpoints();
        self.context = String::new();
        self.check_documents();
        self.context = String::new();
        self.check_retention();
        self.check_deletable();
        self.check_cold();
        self.context = String::new();
        for r in &m.reactions {
            self.entity = None;
            self.context = match &r.trigger {
                Trigger::Enters(s) => format!("on {} enters {s}", r.entity),
                Trigger::Becomes(e) => format!("on {} becomes {}", r.entity, print::expr(e)),
                Trigger::Before(a) => format!("before {}.{a}", r.entity),
                Trigger::Created => format!("on {} created", r.entity),
                Trigger::Changes => format!("on {} changes", r.entity),
                Trigger::Delivered => format!("on {} delivered", r.entity),
                Trigger::Failed => format!("on {} failed", r.entity),
                Trigger::Held => format!("on {} held", r.entity),
                Trigger::Expired => format!("on {} expired", r.entity),
                Trigger::Skipped => format!("on {} skipped", r.entity),
                Trigger::Rejected => format!("on {} rejected", r.entity),
                Trigger::Deleted => format!("on {} deleted", r.entity),
            };
            self.push();
            if r.trigger == Trigger::Rejected {
                let t = self.rejected_type(r);
                self.bind(&r.binding, t);
                self.stmts(&r.body);
                self.pop();
                continue;
            }
            if r.trigger.is_outcome() {
                let t = self.outcome_type(r);
                self.bind(&r.binding, t);
                self.stmts(&r.body);
                self.pop();
                continue;
            }
            self.bind(&r.binding, T::Ent(r.entity.clone()));
            if let Trigger::Becomes(e) = &r.trigger {
                self.entity = m.entity(&r.entity);
                let saved = self.scopes.clone();
                self.infer(e);
                self.scopes = saved;
                self.entity = None;
            }
            self.stmts(&r.body);
            self.pop();
        }
        for role in &m.roles {
            for rule in &role.rules {
                self.check_rule(rule);
            }
        }
        for rule in &m.rules {
            self.check_rule(rule);
        }
        self.context = "seed".into();
        for s in &m.seeds {
            self.push();
            self.stmts(&s.body);
            self.pop();
        }
        // fixtures in dependency order, remembering their variables for `use`
        let mut done: HashSet<String> = HashSet::new();
        let mut pending: Vec<&Block> = m.fixtures.iter().collect();
        while !pending.is_empty() {
            let before = pending.len();
            pending.retain(|fx| {
                let ready = fx
                    .extends
                    .as_ref()
                    .is_none_or(|p| done.contains(p) || !m.fixtures.iter().any(|f| &f.name == p));
                if !ready {
                    return true;
                }
                self.context = format!("fixture {}", fx.name);
                let mut scope = fx
                    .extends
                    .as_ref()
                    .and_then(|p| self.fixture_scopes.get(p).cloned())
                    .unwrap_or_default();
                self.scopes.push(std::mem::take(&mut scope));
                self.stmts(&fx.body);
                let s = self.scopes.pop().unwrap();
                self.fixture_scopes.insert(fx.name.clone(), s);
                done.insert(fx.name.clone());
                false
            });
            if pending.len() == before {
                break;
            }
        }
        for t in &m.tests {
            self.context = format!("test {:?}", t.name);
            self.push();
            self.stmts(&t.body);
            self.pop();
        }
        for metric in &m.metrics {
            self.push();
            for p in &metric.params {
                let t =
                    p.ty.as_ref()
                        .map(|t| self.decl_ty(t, std::slice::from_ref(&p.name)))
                        .unwrap_or(T::Unknown);
                self.bind(&p.name, self.param_unit_root(&p.name, t));
            }
            for (_, e) in &metric.meta {
                self.infer(e);
            }
            let saved = self.in_formula;
            self.in_formula = !metric.control;
            self.current = Some(("metric".into(), metric.name.clone()));
            for (_, e) in &metric.formulas {
                let t = self.infer(e);
                if let Some(ret) = &metric.ret {
                    let d = self.decl_ty(ret, &["self".into()]);
                    self.assign(&d, &t, e.span, "metric");
                }
            }
            self.in_formula = saved;
            self.current = None;
            self.pop();
        }
        for mig in m.migrations.iter().chain(m.changes.iter()) {
            self.context = format!("migration {}", mig.name);
            for s in &mig.body {
                if let StmtKind::Migration { keyword, paths, .. } = &s.kind {
                    if let Some(p) = paths.last().filter(|p| p.len() == 2 && keyword != "rename") {
                        self.record_write(&p[0], &p[1], s.span);
                    }
                }
            }
        }
    }

    fn check_rule(&mut self, rule: &Rule) {
        let Some(cond) = &rule.condition else { return };
        let target = rule
            .targets
            .first()
            .and_then(|t| t.first())
            .cloned()
            .unwrap_or_default();
        self.push();
        if let ExprKind::Lambda { params, body } = &cond.kind {
            if let Some(p) = params.first() {
                let t = if self.m.entity(&target).is_some() {
                    T::Ent(target)
                } else {
                    T::Unknown
                };
                self.bind(p, t);
            }
            let t = self.infer(body);
            self.condition(&t, body.span, "a rule");
        } else {
            let t = self.infer(cond);
            self.condition(&t, cond.span, "a rule");
        }
        self.pop();
    }

    /// The members an entity gets from its traits must come from one trait each, and a
    /// collection without `via` must have one field of the other entity to be the inverse of.
    fn check_relations_and_traits(&mut self, e: &'m Entity) {
        // trait name → the members it defines itself
        let mut owner: HashMap<&str, &str> = HashMap::new();
        let mut queue: std::collections::VecDeque<&str> =
            e.traits.iter().map(String::as_str).collect();
        let mut seen: Vec<&str> = Vec::new();
        let own: HashSet<&str> = e
            .fields
            .iter()
            .filter(|f| !f.default_override)
            .map(|f| f.name.as_str())
            .collect();
        while let Some(t) = queue.pop_front() {
            if seen.contains(&t) {
                continue;
            }
            seen.push(t);
            let Some(te) = self.m.entity(t) else { continue };
            for f in te.fields.iter().filter(|f| !f.default_override) {
                match owner.get(f.name.as_str()) {
                    Some(first) if *first != te.name.as_str() && !own.contains(f.name.as_str()) => {
                        self.error(
                            e.span,
                            format!(
                                "`{}` is defined by both {first} and {}, the traits of {}: rename one, or define `{}` in {} itself",
                                f.name, te.name, e.name, f.name, e.name
                            ),
                        );
                    }
                    Some(_) => {}
                    None => {
                        owner.insert(f.name.as_str(), te.name.as_str());
                    }
                }
            }
            queue.extend(te.traits.iter().map(String::as_str));
        }
        for f in &e.fields {
            if f.via.is_some() || f.through.is_some() || f.formula.is_some() {
                continue;
            }
            let Some(Ty::List(inner)) = &f.ty else {
                continue;
            };
            let Ty::Path { segments, .. } = inner.as_ref() else {
                continue;
            };
            if segments.len() != 1 {
                continue;
            }
            let Some(child) = self.m.entity(&segments[0]) else {
                continue;
            };
            let candidates: Vec<&str> = child
                .fields
                .iter()
                .filter(|cf| {
                    matches!(cf.ty.as_ref().map(|t| match t {
                        Ty::Optional(i) => i.as_ref(),
                        other => other,
                    }), Some(Ty::Path { segments, .. })
                        if segments.len() == 1
                            && (segments[0] == e.name || e.traits.contains(&segments[0])))
                })
                .map(|cf| cf.name.as_str())
                .collect();
            if candidates.len() > 1 {
                self.error(
                    f.span,
                    format!(
                        "`{}.{}` is ambiguous: {} refers to {} in {}; say which one with `via`, as in `{}: [{}] via {}`",
                        e.name,
                        f.name,
                        child.name,
                        e.name,
                        candidates.iter().map(|c| format!("`{c}`")).collect::<Vec<_>>().join(" and "),
                        f.name,
                        child.name,
                        candidates[0]
                    ),
                );
            }
        }
    }

    /// `shown as`: once by default and once per name, on an entity whose records are shown
    /// apart from one another (not a value record, a trait, a ledger)
    fn check_shown(&mut self, e: &'m Entity) {
        let mut seen: Vec<&str> = Vec::new();
        for f in e.fields.iter().filter(|f| f.label.is_some()) {
            let v = f.label.as_deref().unwrap_or_default(); // fallback: filtered on Some above
            if e.kind != EntityKind::Entity || e.is_ledger {
                self.error(
                    f.span,
                    format!(
                        "`shown as` is for an entity: {} shows its values as they are",
                        e.name
                    ),
                );
                continue;
            }
            if seen.contains(&v) {
                let what = if v.is_empty() {
                    "`shown as`".to_string()
                } else {
                    format!("`shown as {v}:`")
                };
                self.error(f.span, format!("{what} is declared twice in {}", e.name));
            }
            seen.push(v);
        }
    }

    fn check_entity(&mut self, e: &'m Entity) {
        self.check_relations_and_traits(e);
        self.check_record_format(e);
        self.check_shown(e);
        self.entity = Some(e);
        let self_root = vec!["self".to_string()];
        for f in &e.fields {
            self.check_file_field(e, f);
            self.check_stored_value(e, f);
            let decl = f.ty.as_ref().map(|t| self.decl_ty_field(t, f.per_company));
            self.company_ctx = f.per_company;
            if let Some(d) = &f.default {
                self.in_formula = false;
                self.current = Some((e.name.clone(), format!("{}#default", f.name)));
                let t = self.infer(d);
                self.current = None;
                if let Some(decl) = &decl {
                    self.assign(decl, &t, d.span, "default");
                }
            }
            if let Some(formula) = &f.formula {
                self.in_formula = !crate::query_formula(&f.name);
                self.current = Some((e.name.clone(), f.name.clone()));
                let t = self.infer(formula);
                self.current = None;
                if let Some(decl) = &decl {
                    self.assign(decl, &t, formula.span, "formula");
                }
                self.in_formula = false;
            }
            if let Some(w) = &f.where_ {
                // the rule holds for the value, or for each element of a collection
                let ft = match decl.clone().unwrap_or(T::Unknown).unopt() {
                    T::Coll { elem, .. } => (**elem).clone(),
                    t => t.clone(),
                };
                match w {
                    Where::Compare(op, x) => {
                        let xt = self.infer(x);
                        self.binary_types(*op, ft.unopt().clone(), xt, x.span);
                    }
                    Where::Expr(x) => {
                        if let ExprKind::Lambda { params, body } = &x.kind {
                            self.push();
                            if let Some(p) = params.first() {
                                self.bind(p, ft.unopt().clone());
                            }
                            let t = self.infer(body);
                            self.condition(&t, body.span, "`where`");
                            self.pop();
                        } else if !matches!(
                            x.kind,
                            ExprKind::Binary {
                                op: BinOp::Range,
                                ..
                            }
                        ) {
                            let t = self.infer(x);
                            self.condition(&t, x.span, "`where`");
                        } else {
                            self.infer(x);
                        }
                    }
                }
            }
            if let Some(r) = &f.required_when {
                self.infer(r);
            }
            self.company_ctx = false;
        }
        let _ = self_root;
        for c in &e.checks {
            if e.is_ledger && c.warn {
                self.error(c.span, "a ledger row cannot carry a warning (rows are never edited): use `check` to refuse the row");
            }
            if !c.per.is_empty() {
                let key: Vec<(Option<String>, T)> = c
                    .per
                    .iter()
                    .map(|k| {
                        (
                            Some(k.clone()),
                            e.field(k)
                                .and_then(|f| f.ty.as_ref())
                                .map(|t| self.decl_ty(t, &["self".into()]))
                                .unwrap_or(T::Unknown),
                        )
                    })
                    .collect();
                self.group_key = Some(T::Tuple(key));
                self.push();
                if let ExprKind::Lambda { params, body } = &c.cond.kind {
                    if let Some(p) = params.first() {
                        // rows of a group share its key columns, and what the ledger's row
                        // rules make equal to them (`check product == lot.product`)
                        let mut facts: Vec<Fact> = c
                            .per
                            .iter()
                            .map(|k| Fact {
                                rel: vec![k.clone()],
                                target: vec![p.clone(), "key".into(), k.clone()],
                            })
                            .collect();
                        let derived = self.ledger_facts(&e.name, &facts);
                        facts.extend(derived);
                        self.bind(
                            p,
                            T::Coll {
                                elem: Box::new(T::Ent(e.name.clone())),
                                set: false,
                                facts,
                            },
                        );
                    }
                    let t = self.infer(body);
                    self.condition(&t, body.span, "`check`");
                } else {
                    let t = self.infer(&c.cond);
                    self.condition(&t, c.cond.span, "`check`");
                }
                self.pop();
                self.group_key = None;
            } else {
                let t = self.infer(&c.cond);
                self.condition(&t, c.cond.span, "`check`");
            }
            self.in_fstring += 1;
            self.infer(&c.message);
            self.in_fstring -= 1;
        }
        for u in &e.uniques {
            if let Some(w) = &u.when {
                self.infer(w);
            }
        }
        if let Some(fr) = &e.frozen {
            self.infer(&fr.when);
        }
        // `except` / `live`: fields of this entity; `live` only where something is frozen (the
        // entity, or the document it is a line of)
        let m = self.m;
        let has = |n: &str| m.find_field(e, n).is_some();
        if let Some(fr) = &e.frozen {
            for n in fr.except.iter().chain(
                fr.live
                    .iter()
                    .filter(|n| !e.live_decls.iter().any(|(d, _)| d == *n)),
            ) {
                if !has(n) {
                    self.error(fr.span, format!("`{n}` is not a field of {}", e.name));
                }
            }
        }
        for (n, span) in &e.live_decls {
            if m.frozen_owner(e).is_none() {
                self.error(*span, format!("`live {n}`: {} is never frozen (it has no `frozen when`, and it is not a line of a document that has one)", e.name));
            } else if !has(n) {
                self.error(*span, format!("`{n}` is not a field of {}", e.name));
            } else if m.find_field(e, n).is_some_and(|f| f.formula.is_none()) {
                self.error(*span, format!("`live {n}`: only formulas can be live (`{n}` is stored; to change it on a frozen record use `except`)"));
            }
        }
        for flow in &e.flows {
            for t in &flow.transitions {
                if let Some(w) = &t.when {
                    self.infer(w);
                }
                if let Some(u) = &t.unless {
                    self.infer(u);
                }
            }
        }
        for flow in &e.flows {
            for t in &flow.transitions {
                self.context = format!(
                    "flow {} → {}{}",
                    t.from.join(" | "),
                    t.to,
                    t.by.as_ref()
                        .map(|b| format!(" by {b}"))
                        .unwrap_or_default()
                );
                self.record_write(&e.name, &flow.field, t.span);
            }
        }
        for a in &e.actions {
            self.context = format!("action {}.{}", e.name, a.name);
            self.push();
            self.bind_params(&a.params);
            self.fn_ret = a.ret.as_ref().map(|t| self.decl_ty(t, &["self".into()]));
            self.stmts(&a.body);
            self.fn_ret = None;
            self.pop();
        }
        for f in &e.methods {
            self.context = format!("fn {}.{}", e.name, f.name);
            self.check_fn(f);
        }
        for p in &e.posts {
            self.context = format!("post {} → {}", e.name, p.ledger);
            if let Some(w) = &p.when {
                self.current = Some((p.ledger.clone(), "*".into()));
                self.infer(w);
                self.current = None;
            }
            self.push();
            self.bind("__ledger", T::Ent(p.ledger.clone()));
            self.in_post = Some(p.ledger.clone());
            self.stmts(&p.body);
            self.in_post = None;
            self.pop();
        }
        self.entity = None;
    }

    fn check_fn(&mut self, f: &FnDef) {
        let Some(body) = &f.body else { return };
        self.push();
        self.bind_params(&f.params);
        self.fn_ret = f.ret.as_ref().map(|t| self.decl_ty(t, &["self".into()]));
        if f.ret.is_some() && !always_returns(body) {
            self.error(
                f.span,
                format!("`{}` does not return a value on every path: end each one with `return` (or `fail`)", f.name),
            );
        }
        self.stmts(body);
        self.fn_ret = None;
        self.pop();
    }

    fn bind_params(&mut self, params: &[Param]) {
        for p in params {
            if let Some(d) = &p.default {
                self.infer(d);
            }
            let t =
                p.ty.as_ref()
                    .map(|t| self.decl_ty(t, &["self".into()]))
                    .unwrap_or(T::Unknown);
            let t = self.param_unit_root(&p.name, t);
            self.bind(&p.name, t);
        }
    }

    /// An unparameterized `Money` parameter has its own currency: `Money<amount.currency>`.
    fn param_unit_root(&self, name: &str, t: T) -> T {
        match t {
            T::Money {
                cur: Unit::Unknown,
                exact,
            } => T::Money {
                cur: Unit::Path(vec![name.into(), "currency".into()]),
                exact,
            },
            other => other,
        }
    }

    // ---- scopes -----------------------------------------------------------------------

    fn push(&mut self) {
        self.scopes.push(Default::default());
    }

    fn pop(&mut self) {
        self.scopes.pop();
    }

    fn bind(&mut self, name: &str, ty: T) {
        if let Some(s) = self.scopes.last_mut() {
            s.insert(name.to_string(), Local { ty, func: None });
        }
    }

    fn local(&self, name: &str) -> Option<&Local> {
        self.scopes.iter().rev().find_map(|s| s.get(name))
    }

    // ---- declared types ---------------------------------------------------------------

    fn decl_ty_field(&mut self, ty: &Ty, per_company: bool) -> T {
        let saved = self.company_ctx;
        self.company_ctx = per_company;
        let t = self.decl_ty(ty, &["self".into()]);
        self.company_ctx = saved;
        t
    }

    /// Type of a declaration. Unit paths are rooted at `root` when they start with a field
    /// of the current entity, at a parameter or local, at `current`, or at `company` in a
    /// per-company member.
    fn decl_ty(&mut self, ty: &Ty, root: &[String]) -> T {
        match ty {
            Ty::Path {
                segments,
                args,
                span,
            } => {
                if segments.len() != 1 {
                    return T::Unknown;
                }
                let name = segments[0].as_str();
                let unit = |c: &mut Self, i: usize| {
                    args.get(i)
                        .map(|a| c.unit_of_ty(a, root))
                        .unwrap_or(Unit::Unknown)
                };
                match name {
                    n if TEXT_TYPES.contains(&n) => {
                        T::Text(TEXT_TYPES.iter().find(|t| **t == n).unwrap())
                    }
                    "Int" => T::Num(Num::Int),
                    "Decimal" => T::Num(Num::Decimal),
                    "Percent" => T::Num(Num::Percent),
                    "Bool" => T::Bool,
                    "Date" => T::Date,
                    "DateTime" => T::DateTime,
                    "Duration" => T::Duration,
                    "DateRange" => T::DateRange,
                    "YearMonth" => T::YearMonth,
                    "Role" => T::Role,
                    "Money" => T::Money {
                        cur: unit(self, 0),
                        exact: false,
                    },
                    "Price" => T::Price {
                        cur: unit(self, 0),
                        per: unit(self, 1),
                        exact: false,
                    },
                    "Qty" => T::Qty {
                        unit: unit(self, 0),
                        exact: false,
                    },
                    "Exact" => args
                        .first()
                        .map(|a| self.decl_ty(a, root).with_exact(true))
                        .unwrap_or(T::Unknown),
                    n if self.m.entity(n).is_some() => T::Ent(n.to_string()),
                    n if typerule_ir::formats::is_json(self.m, n) => T::Json,
                    n => match self.m.enum_def(n) {
                        Some(e) => T::Enum {
                            name: n.to_string(),
                            variants: e.variants.iter().map(|v| v.name.clone()).collect(),
                        },
                        None => {
                            let _ = span;
                            T::Unknown
                        }
                    },
                }
            }
            Ty::Optional(i) => T::opt(self.decl_ty(i, root)),
            Ty::List(i) => T::list(self.decl_ty(i, root)),
            Ty::Set(i) => T::Coll {
                elem: Box::new(self.decl_ty(i, root)),
                set: true,
                facts: Vec::new(),
            },
            Ty::Map(_, v) => T::Map(Box::new(self.decl_ty(v, root))),
            Ty::Tuple(fs) => T::Tuple(
                fs.iter()
                    .map(|(n, t)| (Some(n.clone()), self.decl_ty(t, root)))
                    .collect(),
            ),
            Ty::Enum(vs) => T::Enum {
                name: format!(
                    "enum({})",
                    vs.iter()
                        .map(|v| v.name.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
                variants: vs.iter().map(|v| v.name.clone()).collect(),
            },
            Ty::Union(_) | Ty::Error => T::Unknown,
        }
    }

    fn unit_of_ty(&mut self, ty: &Ty, root: &[String]) -> Unit {
        let Ty::Path { segments, span, .. } = ty else {
            return Unit::Unknown;
        };
        let first = segments[0].as_str();
        if segments.len() == 1 {
            let is_field = self
                .entity
                .is_some_and(|e| self.m.find_field(e, first).is_some());
            let is_local = self.local(first).is_some();
            // `Qty<g>` next to a field `g`: grams, or the unit of the field? Neither silently.
            if (is_field || is_local)
                && (self.units.contains_key(first) || self.currencies.contains(first))
            {
                let what = if is_field { "a field" } else { "a variable" };
                self.error(
                    *span,
                    format!("`{first}` is a unit or a currency and {what} here too, so the type is ambiguous: rename the {} (`{first}_value`, `{first}_unit`)", if is_field { "field" } else { "variable" }),
                );
                return Unit::Unknown;
            }
            if !is_field && !is_local && first != "company" {
                if !self.units.contains_key(first) && !self.currencies.contains(first) {
                    self.error(*span, format!("unknown unit or currency `{first}`"));
                }
                return Unit::Const(first.to_string());
            }
        }
        if first == "owner" || first == "current" {
            return Unit::Path(segments.clone());
        }
        if first == "company" && self.company_ctx {
            return Unit::Path(segments.clone());
        }
        if self.local(first).is_some() {
            return Unit::Path(segments.clone());
        }
        let mut p = root.to_vec();
        p.extend(segments.iter().cloned());
        Unit::Path(p)
    }

    // ---- assignability ----------------------------------------------------------------

    fn assign(&mut self, target: &T, value: &T, span: Span, what: &str) {
        let target_inner = target.unopt();
        let value_inner = value.unopt();
        let art = if what.starts_with("the ") {
            String::new()
        } else {
            format!("{} ", article(what))
        };
        // a value that may be missing, where one is required
        if !matches!(target, T::Opt(_) | T::Unknown | T::None) {
            match value {
                T::None => {
                    self.error(
                        span,
                        format!(
                            "cannot store none in {art}{what} of type {target}: it is required"
                        ),
                    );
                    return;
                }
                // a default that may be missing gives no default, and a field written with a
                // missing value is reported as required when the transaction commits
                T::Opt(_) if what == "default" || what == "field" => {}
                T::Opt(_) if !matches!(target_inner, T::Coll { .. }) => {
                    self.error(
                        span,
                        format!("{value} may be none, and {art}{what} of type {target} is required: give a default with `??`, or check it is not none first"),
                    );
                    return;
                }
                _ => {}
            }
        }
        match (target_inner, value_inner) {
            (
                T::Money {
                    cur: a,
                    exact: false,
                },
                T::Money { cur: b, exact },
            ) => {
                if *exact {
                    self.error(
                        span,
                        format!(
                            "{value} must be rounded with .round() before it is stored as {target}"
                        ),
                    );
                }
                match (a, b) {
                    (Unit::Const(x), Unit::Const(y)) => {
                        if x != y {
                            self.error(
                                span,
                                format!("cannot store {value} in {art}{what} of type {target}"),
                            );
                        }
                    }
                    // a currency read from the data and a fixed one: the same only by chance
                    (Unit::Const(_), Unit::Path(_)) | (Unit::Path(_), Unit::Const(_)) => {
                        self.error(
                            span,
                            format!("cannot store {value} in {art}{what} of type {target}: they may be in different currencies (convert it with `convert(…, to=…)`)"),
                        );
                    }
                    _ => {}
                }
            }
            (T::Price { exact: false, .. }, T::Price { exact: true, .. }) => {
                self.error(
                    span,
                    format!(
                        "{value} must be rounded with .round() before it is stored as {target}"
                    ),
                );
            }
            (
                T::Qty {
                    unit: Unit::Const(a),
                    ..
                },
                T::Qty {
                    unit: Unit::Const(b),
                    ..
                },
            ) => {
                if self.units.get(a) != self.units.get(b) {
                    self.error(
                        span,
                        format!("cannot store {value} in {art}{what} of type {target}"),
                    );
                }
            }
            (T::Ent(a), T::Ent(b)) => {
                if a != b && !self.compatible_entities(a, b) {
                    self.error(span, format!("expected {target}, found {value}"));
                }
            }
            (T::Enum { name, variants }, T::Variant(v)) => {
                if !variants.contains(v) {
                    self.error(span, format!("`{v}` is not a value of {name}"));
                }
            }
            (T::Enum { name: x, .. }, T::Enum { name: y, .. }) if x != y => {
                self.error(
                    span,
                    format!("cannot store {value} in {art}{what} of type {target}"),
                );
            }
            // pairs written for a map, `{"reference": o.number}`, or another map
            (T::Map(_), v) if maps::map_like(v) => {}
            (T::Coll { elem: te, .. }, T::Coll { elem: ve, .. }) => {
                if let (T::Ent(x), T::Ent(y)) = (te.unopt(), ve.unopt()) {
                    if x != y && !self.compatible_entities(x, y) {
                        self.error(span, format!("expected {target}, found {value}"));
                    }
                }
            }
            // a number where an amount or a duration is expected: only 0 has no unit
            (T::Money { .. } | T::Qty { .. } | T::Price { .. } | T::Duration, T::Zero) => {}
            (T::Num(_), T::Zero) => {}
            // different kinds of value: an amount where a quantity is expected, text for a date…
            (t, v) => {
                if let (Some(k1), Some(k2)) = (kind_of(t), kind_of(v)) {
                    if k1 != k2 {
                        self.error(
                            span,
                            format!("cannot store {value} in {art}{what} of type {target}"),
                        );
                    }
                }
            }
        }
    }

    /// The type of two branches (`a if c else b`, the arms of a match, `x ?? y`): they must be
    /// of the same type, else the result would be typed as the first and checked as it.
    fn unify_at(&mut self, a: T, b: T, span: Span) -> T {
        let (x, y) = (a.unopt(), b.unopt());
        let clash = match (x, y) {
            (T::Unknown, _) | (_, T::Unknown) | (T::None, _) | (_, T::None) => false,
            (T::Zero, o) | (o, T::Zero) => !matches!(
                o,
                T::Num(_) | T::Money { .. } | T::Qty { .. } | T::Price { .. } | T::Duration
            ),
            (T::Money { cur: p, .. }, T::Money { cur: q, .. })
            | (T::Price { cur: p, .. }, T::Price { cur: q, .. }) => currencies_may_differ(p, q),
            (T::Qty { unit: p, .. }, T::Qty { unit: q, .. }) => !self.same_unit(p, q, false),
            (T::Ent(p), T::Ent(q)) => {
                p != q && !self.compatible_entities(p, q) && self.common_trait(p, q).is_none()
            }
            (T::Enum { name: p, .. }, T::Enum { name: q, .. }) => p != q,
            (T::Variant(v), T::Enum { variants, .. })
            | (T::Enum { variants, .. }, T::Variant(v)) => !variants.contains(v),
            (T::Variant(_), T::Variant(_)) => false,
            (p, q) => matches!((kind_of(p), kind_of(q)), (Some(k1), Some(k2)) if k1 != k2),
        };
        if clash {
            self.error(
                span,
                format!(
                    "the branches have different types, {a} and {b}: they must be of the same type"
                ),
            );
            return T::Unknown;
        }
        // two entities of the same trait: the trait
        if let (T::Ent(p), T::Ent(q)) = (a.unopt(), b.unopt()) {
            if p != q && !self.compatible_entities(p, q) {
                if let Some(t) = self.common_trait(p, q) {
                    let t = T::Ent(t);
                    return if matches!(a, T::Opt(_)) || matches!(b, T::Opt(_)) {
                        T::opt(t)
                    } else {
                        t
                    };
                }
            }
        }
        // quantities in different units of one kind: either unit
        if let (T::Qty { unit: p, .. }, T::Qty { unit: q, .. }) = (a.unopt(), b.unopt()) {
            if p != q {
                if let (Some(mut us), Some(vs)) = (self.unit_values(p), self.unit_values(q)) {
                    us.extend(
                        vs.into_iter()
                            .filter(|v| !us.contains(v))
                            .collect::<Vec<_>>(),
                    );
                    let unit = if us.len() == 1 {
                        Unit::Const(us.remove(0))
                    } else {
                        Unit::OneOf(us)
                    };
                    let opt = matches!(a, T::Opt(_)) || matches!(b, T::Opt(_));
                    let t = unify(a, b);
                    let t = match t.unopt() {
                        T::Qty { exact, .. } => T::Qty {
                            unit,
                            exact: *exact,
                        },
                        _ => t,
                    };
                    return if opt { T::opt(t) } else { t };
                }
            }
        }
        unify(a, b)
    }

    /// The first trait two entities share, in the order the first declares them.
    fn common_trait(&self, a: &str, b: &str) -> Option<String> {
        let ea = self.m.entity(a)?;
        let eb = self.m.entity(b)?;
        ea.traits.iter().find(|t| self.m.implements(eb, t)).cloned()
    }

    fn compatible_entities(&self, target: &str, value: &str) -> bool {
        let (Some(t), Some(v)) = (self.m.entity(target), self.m.entity(value)) else {
            return true;
        };
        self.m.implements(v, &t.name) || self.m.implements(t, &v.name)
    }

    // ---- statements -------------------------------------------------------------------

    fn stmts(&mut self, stmts: &[Stmt]) {
        let n = self.narrowed.len();
        for s in stmts {
            self.stmt(s);
            // `if x == none: return …` → x is not none afterwards
            if let StmtKind::If {
                cond,
                then,
                otherwise: None,
                binding: None,
            } = &s.kind
            {
                if then
                    .last()
                    .is_some_and(|l| matches!(l.kind, StmtKind::Return(_) | StmtKind::Fail(_)))
                {
                    let f = self.facts_false(cond);
                    self.narrowed.extend(f);
                }
            }
        }
        self.narrowed.truncate(n);
    }

    fn block(&mut self, stmts: &[Stmt]) {
        self.push();
        self.stmts(stmts);
        self.pop();
    }

    fn stmt(&mut self, s: &Stmt) {
        match &s.kind {
            StmtKind::Let { name, ty, value } => {
                let mut t = self.infer(value);
                if let Some(ty) = ty {
                    let d = self.decl_ty(ty, &["self".into()]);
                    self.assign(&d, &t, value.span, "variable");
                    t = d;
                }
                // keep the variable as the root of its own units: `let x = …` then `x.total`
                self.bind(name, t);
            }
            StmtKind::If {
                binding,
                cond,
                then,
                otherwise,
            } => {
                let ct = self.infer(cond);
                // `if x:` on a value that is not true or false would never run its block
                if binding.is_none() {
                    match ct.unopt() {
                        T::Bool | T::Unknown => self.condition(&ct, cond.span, "`if`"),
                        _ => self.error(
                            cond.span,
                            "`if` takes a condition, true or false: for a value that may be missing, `if let v = x:` (or `if x != none:`)",
                        ),
                    }
                }
                let facts = self.facts_true(cond);
                self.push();
                if let Some(b) = binding {
                    self.bind(b, ct.unopt().clone());
                }
                let n = self.narrowed.len();
                self.narrowed.extend(facts);
                self.stmts(then);
                self.narrowed.truncate(n);
                self.pop();
                if let Some(o) = otherwise {
                    let facts = self.facts_false(cond);
                    let n = self.narrowed.len();
                    self.narrowed.extend(facts);
                    self.block(o);
                    self.narrowed.truncate(n);
                }
            }
            StmtKind::For { names, iter, body } => {
                let it = self.infer(iter);
                let elem = match it.unopt() {
                    T::Coll { elem, .. } => (**elem).clone(),
                    T::Table(n) => T::Ent(n.clone()),
                    // `for key, value in metadata`
                    T::Map(v) => T::Tuple(vec![(None, T::text()), (None, (**v).clone())]),
                    _ => T::Unknown,
                };
                self.push();
                if names.len() == 1 {
                    self.bind(&names[0], elem);
                } else {
                    for (i, n) in names.iter().enumerate() {
                        let t = match &elem {
                            T::Tuple(items) => {
                                items.get(i).map(|(_, t)| t.clone()).unwrap_or(T::Unknown)
                            }
                            _ => T::Unknown,
                        };
                        self.bind(n, t);
                    }
                }
                self.loops += 1;
                self.stmts(body);
                self.loops -= 1;
                self.pop();
            }
            StmtKind::Break | StmtKind::Continue => {
                if self.loops == 0 {
                    let kw = if matches!(s.kind, StmtKind::Break) {
                        "break"
                    } else {
                        "continue"
                    };
                    self.error(s.span, format!("`{kw}` is only used inside a `for` loop"));
                }
            }
            StmtKind::Return(e) => {
                if let Some(e) = e {
                    let t = self.infer(e);
                    if let Some(ret) = self.fn_ret.clone() {
                        self.assign(&ret, &t, e.span, "return value");
                    }
                }
            }
            StmtKind::Require { cond, message } => {
                let t = self.infer(cond);
                self.condition(&t, cond.span, "`require`");
                if let Some(m) = message {
                    self.in_fstring += 1;
                    self.infer(m);
                    self.in_fstring -= 1;
                }
            }
            StmtKind::Erase { target, reason } => self.check_erase(target, reason, s.span),
            StmtKind::Delete(target) => self.check_delete(target, false),
            StmtKind::Restore(target) => self.check_delete(target, true),
            StmtKind::Expr(e) => {
                self.discard_next = matches!(
                    e.kind,
                    ExprKind::Match { .. } | ExprKind::If { .. } | ExprKind::When(_)
                );
                self.infer(e);
                self.discard_next = false;
            }
            StmtKind::Fail(e) | StmtKind::Expect(e) | StmtKind::Clock(e) => {
                self.infer(e);
            }
            StmtKind::Emit(e) => {
                self.infer(e);
            }
            StmtKind::Receive {
                inbound,
                body,
                with,
                ..
            } => {
                let found = self.m.inbounds.iter().find(|i| &i.name == inbound);
                if found.is_none() {
                    self.error(s.span, format!("no inbound `{inbound}`: `receive` runs the code of an inbound on a message"));
                }
                let t = self.infer(body);
                if !matches!(t.unopt(), T::Text(_) | T::Unknown) {
                    self.error(body.span, "`receive` takes the message as text (`receive OrderIn \"{…}\"`) or a file (`receive OrderIn file \"tests/order.json\"`)");
                }
                for (name, v, _) in with {
                    let t = self.infer(v);
                    if !matches!(t, T::Text(_) | T::Unknown | T::None) {
                        self.error(v.span, "what a `fetch` gets back is text (`\"{…}\"`), a file (`file \"tests/payment.json\"`) or `none` (not found)");
                    }
                    if let Some(i) = found {
                        if !i.fetches.iter().any(|f| &f.binding == name) {
                            self.error(v.span, format!("`{inbound}` fetches no `{name}`"));
                        }
                    }
                }
                if let Some(i) = found {
                    for f in &i.fetches {
                        if !with.iter().any(|(n, _, _)| *n == f.binding) {
                            self.error(s.span, format!("`{inbound}` fetches `{}`: say what comes back, `with {} = file \"…\"`", f.binding, f.binding));
                        }
                    }
                }
            }
            StmtKind::Deliver {
                event,
                reply,
                failed,
            } => {
                let m = self.m;
                match m.outbounds.iter().find(|o| &o.event == event) {
                    None => self.error(
                        s.span,
                        format!("`{event}` has no `outbound`: nothing delivers it"),
                    ),
                    Some(o) => {
                        if let Some(r) = reply {
                            let t = self.infer(r);
                            match &o.reply {
                                None => self.error(r.span, format!("the outbound of `{event}` has no `reply`: nothing reads the answer")),
                                Some(want) => {
                                    if !matches!(t.unopt(), T::Ent(n) if n == want) && t != T::Unknown {
                                        self.error(r.span, format!("the reply of `{event}` is {} `{want}`", article(want)));
                                    }
                                }
                            }
                        }
                    }
                }
                if let Some(f) = failed {
                    let t = self.infer(f);
                    if !matches!(t.unopt(), T::Text(_) | T::Unknown) {
                        self.error(f.span, "`deliver … failed` takes the error, as text");
                    }
                }
            }
            StmtKind::ExpectSent { event, .. } => {
                let known = match &event.kind {
                    ExprKind::Call { callee, .. } | ExprKind::Field { base: callee, .. } => {
                        matches!(&callee.kind, ExprKind::Name(n) if self.m.events.iter().any(|e| &e.name == n))
                    }
                    ExprKind::Name(n) => self.m.events.iter().any(|e| &e.name == n),
                    _ => false,
                };
                if !known {
                    self.error(event.span, "`expect sent` takes an event, with the fields to match: `expect sent OrderPlaced(order=o)`");
                } else if matches!(event.kind, ExprKind::Call { .. }) {
                    // the fields given, typed as the event's; the others are not needed
                    if let ExprKind::Call { callee, args } = &event.kind {
                        let ExprKind::Name(n) = &callee.kind else {
                            unreachable!()
                        };
                        let ev = self.m.events.iter().find(|e| &e.name == n).cloned();
                        for a in args {
                            let t = self.infer(&a.value);
                            match (a.name.as_deref(), &ev) {
                                (Some(f), Some(ev)) => match ev.fields.iter().find(|(x, _)| x == f)
                                {
                                    None => self
                                        .error(a.value.span, format!("`{n}` has no field `{f}`")),
                                    Some((_, ty)) => {
                                        let want = self.decl_ty(ty, &["self".into()]);
                                        self.assign(&want, &t, a.value.span, "field");
                                    }
                                },
                                _ => self.error(
                                    a.value.span,
                                    "the fields to match are named: `OrderPlaced(order=o)`",
                                ),
                            }
                        }
                    }
                }
            }
            StmtKind::ExpectError { body, .. } => self.block(body),
            StmtKind::ExpectCompileError { .. } => {}
            StmtKind::Use(name) => {
                if let Some(scope) = self.fixture_scopes.get(name).cloned() {
                    if let Some(s) = self.scopes.last_mut() {
                        s.extend(scope);
                    }
                }
            }
            StmtKind::As { body, .. } => self.stmts(body),
            StmtKind::Assign { target, value, .. } => {
                let vt = self.infer(value);
                // the target as declared: a test on it does not make it required
                let saved = std::mem::take(&mut self.narrowed);
                let tt = self.infer(target);
                self.narrowed = saved;
                // what a test proved about the target holds no more after it is assigned
                if let Some(p) = self.path(target) {
                    self.narrowed.retain(|(q, _)| !q.starts_with(&p));
                }
                if matches!(vt, T::None) && !matches!(tt, T::Opt(_) | T::Unknown | T::None) {
                    let name = match &target.kind {
                        ExprKind::Field { name, .. } | ExprKind::Name(name) => name.clone(),
                        _ => print::expr(target),
                    };
                    self.error(
                        value.span,
                        format!("`{name}` is required: it cannot be none"),
                    );
                    return;
                }
                if let ExprKind::Field { base, name, .. } = &target.kind {
                    let bt = self.type_only(base);
                    if let T::Ent(en) = bt.unopt() {
                        let en2 = en.clone();
                        self.record_write(&en2, name, target.span);
                        if let Some(f) = self.m.entity(en).and_then(|e| self.m.find_field(e, name))
                        {
                            if f.kind == FieldKind::Formula {
                                self.error(
                                    target.span,
                                    format!("`{name}` is a formula: it cannot be assigned"),
                                );
                            }
                        }
                        // the field of a flow moves by its transitions (migrations and changes,
                        // where data fixes may set it, are not checked statement by statement)
                        if let Some(msg) = self
                            .m
                            .entity(en)
                            .and_then(|e| self.m.flow_assignment_error(e, name))
                        {
                            self.error(target.span, msg);
                        }
                    }
                } else if let ExprKind::Name(name) = &target.kind {
                    if self.local(name).is_none() {
                        if let Some(en) = self.entity {
                            let en = en.name.clone();
                            self.record_write(&en, name, target.span);
                        }
                        if let Some(f) = self.entity.and_then(|e| self.m.find_field(e, name)) {
                            if f.kind == FieldKind::Formula {
                                self.error(
                                    target.span,
                                    format!("`{name}` is a formula: it cannot be assigned"),
                                );
                            }
                        }
                        if let Some(msg) = self
                            .entity
                            .and_then(|e| self.m.flow_assignment_error(e, name))
                        {
                            self.error(target.span, msg);
                        }
                    }
                }
                self.assign(&tt, &vt, value.span, "field");
            }
            StmtKind::Meta { value, .. } => {
                if !matches!(&value.kind, ExprKind::Name(_)) {
                    self.infer(value);
                }
            }
            StmtKind::Block { body, .. } => self.block(body),
            StmtKind::Fn(f) => {
                if let Some(s) = self.scopes.last_mut() {
                    s.insert(
                        f.name.clone(),
                        Local {
                            ty: T::Unknown,
                            func: Some(f.clone()),
                        },
                    );
                }
                let saved = self.fn_ret.take();
                self.check_fn(f);
                self.fn_ret = saved;
            }
            StmtKind::Migration { .. } => {}
        }
    }

    // ---- narrowing --------------------------------------------------------------------

    /// What `cond` proves of the values at paths when it is true: `x != none`,
    /// `x in [g, kg]`, `x == Draft`, `x is Kit`, and their `and`, `or` and `not`.
    fn facts_true(&mut self, cond: &Expr) -> Vec<(Vec<String>, Refine)> {
        self.facts(cond, true)
    }

    /// What `cond` proves of the values at paths when it is false.
    fn facts_false(&mut self, cond: &Expr) -> Vec<(Vec<String>, Refine)> {
        self.facts(cond, false)
    }

    fn facts(&mut self, cond: &Expr, holds: bool) -> Vec<(Vec<String>, Refine)> {
        let at = |c: &Self, e: &Expr, r: Refine| -> Vec<(Vec<String>, Refine)> {
            c.path(e).map(|p| (p, r)).into_iter().collect()
        };
        match &cond.kind {
            // `lines.all(i => …)`, `not lines.any(i => …)`, `lines.none(i => …)`: each element
            ExprKind::Call { callee, args } => {
                let ExprKind::Field { base, name, .. } = &callee.kind else {
                    return Vec::new();
                };
                let each = match (name.as_str(), holds) {
                    ("all", true) => true,
                    ("none", true) | ("any", false) => false,
                    _ => return Vec::new(),
                };
                let facts = self.lambda_facts(args, &T::Unknown, each);
                if facts.is_empty() {
                    return Vec::new();
                }
                at(self, base, Refine::Each(facts))
            }
            ExprKind::Unary {
                op: UnOp::Not,
                expr,
            } => self.facts(expr, !holds),
            // both hold, or one of them (`not (a or b)` is `not a and not b`)
            ExprKind::Binary { op, lhs, rhs } if matches!(op, BinOp::And | BinOp::Or) => {
                let (l, r) = (self.facts(lhs, holds), self.facts(rhs, holds));
                if (*op == BinOp::And) == holds {
                    let mut v = l;
                    v.extend(r);
                    v
                } else {
                    either(&l, &r)
                }
            }
            ExprKind::Binary { op, lhs, rhs } => {
                let positive = match op {
                    BinOp::Eq | BinOp::Is | BinOp::In => true,
                    BinOp::Ne | BinOp::IsNot | BinOp::NotIn => false,
                    _ => return Vec::new(),
                };
                // `x == v` held, or `x != v` failed
                let equal = positive == holds;
                if is_none(rhs) {
                    return if equal {
                        Vec::new()
                    } else {
                        at(self, lhs, Refine::Some)
                    };
                }
                let mut out = Vec::new();
                if let Some(vs) = self.variant_names(rhs, matches!(op, BinOp::In | BinOp::NotIn)) {
                    let r = if equal {
                        Refine::In(vs)
                    } else {
                        Refine::NotIn(vs)
                    };
                    out.extend(at(self, lhs, r));
                } else if let (true, true, ExprKind::Name(n)) =
                    (equal, matches!(op, BinOp::Is), &rhs.kind)
                {
                    // `x is Kit`: a record of that entity
                    if self.local(n).is_none() && self.m.entity(n).is_some() {
                        out.extend(at(self, lhs, Refine::Is(n.clone())));
                    }
                }
                // `x?.kind is Kit` → x is not none
                if equal {
                    let mut cur = lhs.as_ref();
                    while let ExprKind::Field { base, optional, .. } = &cur.kind {
                        if *optional {
                            out.extend(at(self, base, Refine::Some));
                        }
                        cur = base;
                    }
                }
                out
            }
            _ => Vec::new(),
        }
    }

    /// The values of an enum an expression names: `Draft`, `g`; with `list`, also `[g, kg]`
    /// and `{Draft, Open}`. `None` when it names something else (a field, a variable).
    fn variant_names(&self, e: &Expr, list: bool) -> Option<Vec<String>> {
        let one = |x: &Expr| match &x.kind {
            ExprKind::Name(n)
                if self.local(n).is_none()
                    && !self
                        .entity
                        .is_some_and(|en| self.m.find_field(en, n).is_some())
                    && self.m.variant(n).is_some() =>
            {
                Some(n.clone())
            }
            _ => None,
        };
        match &e.kind {
            ExprKind::List(items) if list => items
                .iter()
                .map(|a| if a.spread { None } else { one(&a.value) })
                .collect(),
            ExprKind::Set(items) if list => items.iter().map(one).collect(),
            _ if !list => one(e).map(|v| vec![v]),
            _ => None,
        }
    }

    /// Whether the tests around prove the value at `p` is not none.
    fn is_some_at(&self, p: &[String]) -> bool {
        self.narrowed
            .iter()
            .any(|(q, r)| q == p && matches!(r, Refine::Some | Refine::In(_) | Refine::Is(_)))
    }

    /// The type `t` of the value at `p`, with what the tests around prove of it and of its
    /// fields.
    fn refine_path(&self, mut t: T, p: &[String]) -> T {
        for (q, r) in &self.narrowed {
            if q.len() >= p.len() && q[..p.len()] == p[..] {
                t = t.refine_at(&q[p.len()..], r);
            }
        }
        t
    }

    /// The values an enum at a path may have here, the declared ones less those the tests
    /// rule out: `i.ingredient.uom` in `ingredients.where(i => i.ingredient.uom in [g, kg])`.
    /// `None` when the path does not end on an enum.
    fn values_at(&self, p: &[String]) -> Option<Vec<String>> {
        self.values_at_with(p, true)
    }

    /// The values an enum at a path may have, with what the tests prove (`tests`) or as
    /// declared.
    fn values_at_with(&self, p: &[String], tests: bool) -> Option<Vec<String>> {
        let (root, rest) = p.split_first()?;
        let root_ty = match root.as_str() {
            "self" => T::Ent(self.entity?.name.clone()),
            r if r.starts_with('#') => self.pseudo.get(r)?.clone(),
            r => self.local(r)?.ty.clone(),
        };
        let root_ty = if tests {
            self.refine_path(root_ty, &p[..1])
        } else {
            root_ty.bare().clone()
        };
        if rest.is_empty() {
            return match root_ty.unopt() {
                T::Enum { variants, .. } => Some(variants.clone()),
                _ => None,
            };
        }
        let T::Ent(mut en) = root_ty.unopt().clone() else {
            return None;
        };
        let mut ent = self.m.entity(&en)?;
        let (last, mid) = rest.split_last()?;
        for seg in mid {
            let f = self.m.find_field(ent, seg)?;
            match bare_ty(f.ty.as_ref()?) {
                Ty::Path { segments, .. } if segments.len() == 1 => {
                    en = segments[0].clone();
                    ent = self.m.entity(&en)?;
                }
                _ => return None,
            }
        }
        let f = self.m.find_field(ent, last)?;
        let declared: Vec<String> = match bare_ty(f.ty.as_ref()?) {
            Ty::Enum(vs) => vs.iter().map(|v| v.name.clone()).collect(),
            Ty::Path { segments, .. } if segments.len() == 1 => self
                .m
                .enum_def(&segments[0])?
                .variants
                .iter()
                .map(|v| v.name.clone())
                .collect(),
            _ => return None,
        };
        let mut t = T::Enum {
            name: String::new(),
            variants: declared,
        };
        // what the value at the root carries of its fields, and what the tests say of the path
        if tests {
            for (rel, r) in root_ty.known() {
                if rel[..] == rest[..] {
                    t = t.refine(r);
                }
            }
            t = self.refine_path(t, p);
        }
        match t {
            T::Enum { variants, .. } => Some(variants),
            _ => None,
        }
    }

    /// The type `t` as it is where the tests around stop holding: a unit read at a path the
    /// tests narrowed becomes the unit, or the units, it is there (`Qty<uom>` in
    /// `match uom: kg => weight` is `Qty<kg>`; in `where(l => l.uom in [g, kg])`, `Qty<g | kg>`).
    fn settle(&self, t: T) -> T {
        map_units(t, &|u| match u {
            Unit::Path(p) => match (self.values_at(&p), self.values_at_with(&p, false)) {
                (Some(now), Some(all)) if now != all && !now.is_empty() => {
                    if now.len() == 1 {
                        Unit::Const(now[0].clone())
                    } else {
                        Unit::OneOf(now)
                    }
                }
                _ => Unit::Path(p),
            },
            u => u,
        })
    }

    /// The units a unit may be, when they are known: `kg`, `g | kg`, the values of the enum it
    /// is read from.
    fn unit_values(&self, u: &Unit) -> Option<Vec<String>> {
        match u {
            Unit::Const(c) => Some(vec![c.clone()]),
            Unit::OneOf(us) => Some(us.clone()),
            Unit::Path(p) => self.values_at(p).filter(|v| !v.is_empty()),
            Unit::Unknown => None,
        }
    }

    /// All the values of an enum type, whatever the tests say: those of its declaration.
    fn enum_values(&self, name: &str) -> Vec<String> {
        match name.strip_prefix("enum(").and_then(|r| r.strip_suffix(')')) {
            Some(inner) => inner.split(", ").map(str::to_string).collect(),
            None => self
                .m
                .enum_def(name)
                .map(|e| e.variants.iter().map(|v| v.name.clone()).collect())
                .unwrap_or_default(),
        }
    }

    /// The values the tests proved of a lambda's parameter when its body holds (or fails,
    /// with `holds` false), below the parameter: the elements that pass `where(i => i.ingredient.uom in [g, kg])`.
    fn lambda_facts(&mut self, args: &[Arg], elem: &T, holds: bool) -> Vec<(Vec<String>, Refine)> {
        let Some(Arg {
            value:
                Expr {
                    kind: ExprKind::Lambda { params, body },
                    ..
                },
            ..
        }) = args.iter().find(|a| a.name.is_none())
        else {
            return Vec::new();
        };
        let Some(p) = params.first() else {
            return Vec::new();
        };
        self.push();
        self.bind(p, elem.clone());
        let facts = self.facts(body, holds);
        self.pop();
        facts
            .into_iter()
            .filter(|(q, _)| q.first() == Some(p))
            .map(|(q, r)| (q[1..].to_vec(), r))
            .collect()
    }

    /// The element of a collection that passed the lambda of `where`, `find`, `first`…
    fn passed(&mut self, args: &[Arg], elem: &T) -> T {
        let facts = self.lambda_facts(args, elem, true);
        facts
            .iter()
            .fold(elem.clone(), |t, (rel, r)| t.refine_at(rel, r))
    }

    // ---- paths ------------------------------------------------------------------------

    /// Path of an expression from a root, with collection facts applied.
    fn path(&self, e: &Expr) -> Option<Vec<String>> {
        let raw = match &e.kind {
            ExprKind::SelfRef => Some(vec!["self".to_string()]),
            ExprKind::Name(n) => {
                if self.local(n).is_some() || n == "current" || n == "company" && self.company_ctx {
                    Some(vec![n.clone()])
                } else if self
                    .entity
                    .is_some_and(|en| self.m.find_field(en, n).is_some())
                {
                    Some(vec!["self".to_string(), n.clone()])
                } else {
                    None
                }
            }
            ExprKind::Field { base, name, .. } => {
                let mut p = self.path(base)?;
                p.push(name.clone());
                Some(p)
            }
            _ => None,
        }?;
        Some(self.normalize(raw))
    }

    fn normalize(&self, p: Vec<String>) -> Vec<String> {
        let q = self.apply_facts(p);
        // equalities stated by `where` on reference fields of the root's entity:
        // `invoice: Invoice where i => i.currency == payment.currency`
        let Some(root) = q.first().cloned() else {
            return q;
        };
        let entity = match self.local(&root).map(|l| l.ty.bare()) {
            Some(T::Ent(e)) => self.m.entity(e),
            _ if root == "self" => self.entity,
            _ => None,
        };
        if let Some(e) = entity {
            for (a, b) in self.entity_equalities(e) {
                for (from, to) in [(&b, &a), (&a, &b)] {
                    if q.len() > from.len() && q[1..=from.len()] == from[..] {
                        let mut cand = vec![root.clone()];
                        cand.extend(to.iter().cloned());
                        cand.extend(q[from.len() + 1..].iter().cloned());
                        let cand = self.apply_facts(cand);
                        if cand.first() != Some(&root) {
                            return cand;
                        }
                    }
                }
            }
        }
        q
    }

    fn apply_facts(&self, p: Vec<String>) -> Vec<String> {
        let Some(root) = p.first() else { return p };
        if let Some(facts) = self.facts.get(root) {
            for f in facts {
                if p.len() > f.rel.len() && p[1..=f.rel.len()] == f.rel[..] {
                    let mut out = f.target.clone();
                    out.extend(p[f.rel.len() + 1..].iter().cloned());
                    return self.apply_facts(out);
                }
            }
        }
        p
    }

    /// `[field, x…] == [y…]` for each `field: E where v => v.x… == y…` of the entity.
    fn entity_equalities(&self, e: &Entity) -> Vec<(Vec<String>, Vec<String>)> {
        let mut out = Vec::new();
        for f in self.m.all_fields(e) {
            let Some(Where::Expr(Expr {
                kind: ExprKind::Lambda { params, body },
                ..
            })) = &f.where_
            else {
                continue;
            };
            let Some(v) = params.first() else { continue };
            let mut stack = vec![body.as_ref()];
            while let Some(x) = stack.pop() {
                match &x.kind {
                    ExprKind::Binary {
                        op: BinOp::And,
                        lhs,
                        rhs,
                    } => {
                        stack.push(lhs);
                        stack.push(rhs);
                    }
                    ExprKind::Binary {
                        op: BinOp::Eq,
                        lhs,
                        rhs,
                    } => {
                        for (a, b) in [(lhs, rhs), (rhs, lhs)] {
                            if let (Some(rel), None) = (rel_path(a, v), rel_path(b, v)) {
                                if let Some(other) = entity_rel_path(b, e, self.m) {
                                    let mut left = vec![f.name.clone()];
                                    left.extend(rel);
                                    out.push((left, other));
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        out
    }

    // ---- expressions ------------------------------------------------------------------

    /// Infer without reporting (used to look at a receiver twice).
    fn type_only(&mut self, e: &Expr) -> T {
        let n = self.diags.len();
        let t = self.infer(e);
        self.diags.truncate(n);
        t
    }

    /// The type of an expression where the tests around it hold: after `if x != none:`, `x`
    /// is not optional any more.
    fn infer(&mut self, e: &Expr) -> T {
        let before = self.diags.len();
        let t = self.infer_inner(e);
        // a type the checker does not know, with no error said: a hole where a wrong program
        // could pass (`Report::unknowns`)
        if t.is_unknown() && self.diags.len() == before && !matches!(e.kind, ExprKind::Fail(_)) {
            self.unknowns.push((e.span, expr_kind(e)));
        }
        t
    }

    fn infer_inner(&mut self, e: &Expr) -> T {
        let t = self.infer_raw(e);
        // a field of the record itself, `required when` a condition the tests prove
        if let (T::Opt(inner), ExprKind::Name(n)) = (&t, &e.kind) {
            if self.local(n).is_none() {
                if let Some(en) = self.entity {
                    let base = T::Ent(en.name.clone());
                    let root = self.normalize(vec!["self".to_string()]);
                    if self.required_by_facts(&base, Some(&root), n) {
                        return (**inner).clone();
                    }
                }
            }
        }
        // what the tests around proved of the value and of its fields
        if matches!(
            e.kind,
            ExprKind::Name(_)
                | ExprKind::Field {
                    optional: false,
                    ..
                }
                | ExprKind::SelfRef
        ) {
            if let Some(p) = self.path(e) {
                return self.refine_path(t, &p);
            }
        }
        t
    }

    fn infer_raw(&mut self, e: &Expr) -> T {
        match &e.kind {
            ExprKind::Lit(l) => match l {
                Lit::Number(n) if n == "0" => T::Zero,
                Lit::Number(n) if n.contains('.') => T::Num(Num::Decimal),
                Lit::Number(_) => T::Num(Num::Int),
                Lit::Percent(_) => T::Num(Num::Percent),
                Lit::Str(_) => T::text(),
                Lit::Date(_) => T::Date,
                Lit::DateTime(_) => T::DateTime,
                Lit::YearMonth(_) => T::YearMonth,
                Lit::Bool(_) => T::Bool,
                Lit::None => T::None,
            },
            ExprKind::FString(parts) => {
                self.in_fstring += 1;
                for p in parts {
                    if let FPart::Expr(x, spec) = p {
                        let t = self.infer(x);
                        if let Some(spec) = spec {
                            self.check_format(&t, spec, x.span);
                        }
                        // a record in the text is written as it is shown
                        let shown = match t.unopt() {
                            T::Ent(e) => self
                                .m
                                .entity(e)
                                .and_then(|en| self.m.shown_by(en))
                                .map(|f| (e.clone(), f)),
                            _ => None,
                        };
                        if let Some((e, f)) = shown {
                            self.record_read(&e, &f, x.span);
                        }
                    }
                }
                self.in_fstring -= 1;
                T::text()
            }
            ExprKind::Quantity { unit, per, .. } => self.quantity(unit, per.as_deref(), e.span),
            ExprKind::Name(n) => self.name(n, e.span),
            ExprKind::SelfRef => self
                .entity
                .map(|en| T::Ent(en.name.clone()))
                .unwrap_or(T::Unknown),
            ExprKind::Field {
                base,
                name,
                optional,
            } => self.field_access(base, name, *optional, e.span),
            ExprKind::Call { callee, args } => self.call(callee, args, e.span),
            ExprKind::Index { base, index } => {
                // per-company member at a given company: `product.cost[company]`
                if let ExprKind::Field {
                    base: recv, name, ..
                } = &base.kind
                {
                    let rt = self.type_only(recv);
                    if let T::Ent(en) = rt.unopt() {
                        if let Some(f) = self
                            .m
                            .entity(en)
                            .and_then(|ent| self.m.find_field(ent, name))
                        {
                            if f.per_company {
                                self.infer(index);
                                let rp = self.path(recv);
                                let cp = self.path(index);
                                let en = en.clone();
                                return self.member_type(&en, name, rp, cp, e.span);
                            }
                        }
                    }
                }
                let bt = self.infer(base);
                let it = self.infer(index);
                match bt.unopt() {
                    T::Coll { elem, .. } => (**elem).clone(),
                    // a key that is not there is none
                    T::Map(v) => {
                        if !matches!(it.unopt(), T::Text(_) | T::Unknown) {
                            self.error(index.span, format!("the keys of a map are text, not {it}"));
                        }
                        T::opt((**v).clone())
                    }
                    _ => T::Unknown,
                }
            }
            ExprKind::Unary { op, expr } => {
                let t = self.infer(expr);
                match op {
                    UnOp::Not => {
                        self.condition(&t, expr.span, "`not`");
                        T::Bool
                    }
                    UnOp::Neg => match t.unopt() {
                        T::Num(_)
                        | T::Zero
                        | T::Duration
                        | T::Money { .. }
                        | T::Price { .. }
                        | T::Qty { .. }
                        | T::Unknown => t,
                        other => {
                            self.error(e.span, format!("cannot negate {other}: `-` takes a number, an amount, a quantity, a price or a duration"));
                            T::Unknown
                        }
                    },
                }
            }
            ExprKind::Binary { op, lhs, rhs } => self.binary(*op, lhs, rhs, e.span),
            ExprKind::If {
                cond,
                then,
                otherwise,
            } => self.if_expr(cond, then, otherwise, e.span),
            ExprKind::Lambda { params, body } => {
                self.push();
                for p in params {
                    self.bind(p, T::Unknown);
                }
                let r = self.infer(body);
                self.pop();
                T::Fn {
                    params: params.len(),
                    ret: Box::new(r),
                }
            }
            ExprKind::Tuple(items) => T::Tuple(
                items
                    .iter()
                    .map(|(n, x)| (n.clone(), self.infer(x)))
                    .collect(),
            ),
            ExprKind::List(items) => {
                let mut elem = T::Unknown;
                for a in items {
                    let t = self.infer(&a.value);
                    let t = if a.spread {
                        match t {
                            T::Coll { elem, .. } => *elem,
                            other => other,
                        }
                    } else {
                        t
                    };
                    // the elements may be of each item: their values together
                    elem = unify(elem, t);
                }
                T::list(elem)
            }
            ExprKind::Set(items) => {
                let mut elem = T::Unknown;
                for x in items {
                    let t = self.infer(x);
                    elem = match (&elem, t) {
                        (T::Unknown, t) => t,
                        (_, T::Coll { elem: inner, .. }) if elem.is_unknown() => *inner,
                        _ => elem,
                    };
                }
                T::Coll {
                    elem: Box::new(elem),
                    set: true,
                    facts: Vec::new(),
                }
            }
            ExprKind::When(arms) => self.when_expr(arms),
            ExprKind::Match { subject, arms } => self.match_expr(subject, arms, e.span),
            ExprKind::Block(stmts) => {
                self.push();
                let mut last = T::Unknown;
                for (i, s) in stmts.iter().enumerate() {
                    if i + 1 == stmts.len() {
                        if let StmtKind::Expr(x) = &s.kind {
                            last = self.infer(x);
                            continue;
                        }
                    }
                    self.stmt(s);
                }
                self.pop();
                last
            }
            ExprKind::As { body, .. } => self.infer(body),
            ExprKind::Fail(x) => {
                self.in_fstring += 1;
                self.infer(x);
                self.in_fstring -= 1;
                T::Unknown
            }
            ExprKind::Error => T::Unknown,
        }
    }

    fn quantity(&mut self, unit: &str, per: Option<&str>, span: Span) -> T {
        if Self::is_duration_unit(unit) {
            return T::Duration;
        }
        let known = |c: &Self, u: &str| c.units.contains_key(u) || c.currencies.contains(u);
        if !known(self, unit) {
            self.error(span, format!("unknown unit or currency `{unit}`"));
            return T::Unknown;
        }
        if let Some(p) = per {
            if !self.units.contains_key(p) {
                self.error(span, format!("unknown unit `{p}`"));
            }
            return T::Price {
                cur: Unit::Const(unit.into()),
                per: Unit::Const(p.into()),
                exact: false,
            };
        }
        if self.currencies.contains(unit) {
            T::Money {
                cur: Unit::Const(unit.into()),
                exact: false,
            }
        } else {
            T::Qty {
                unit: Unit::Const(unit.into()),
                exact: false,
            }
        }
    }

    fn name(&mut self, n: &str, span: Span) -> T {
        if let Some(l) = self.local(n) {
            return l.ty.clone();
        }
        if n == "env" && self.is_env(n) {
            self.error(
                span,
                "`env` is read one variable at a time: `env.NAME`, a variable of typerule.toml ([vars])",
            );
            return T::Unknown;
        }
        match n {
            "me" => return T::Ent("User".into()),
            "current" => return T::Current,
            "company" if self.company_ctx => return T::Ent("Company".into()),
            "owner" => return T::Unknown,
            _ => {}
        }
        if let Some(en) = self.entity {
            if self.m.find_field(en, n).is_some() {
                let ename = en.name.clone();
                // a ledger's posting reads the record's own fields by their names
                if self.in_post.is_some() {
                    self.retention_access(&T::Ent(ename.clone()), n, span);
                }
                let company = if self.company_ctx {
                    Some(vec!["company".to_string()])
                } else {
                    None
                };
                return self.member_type(&ename, n, Some(vec!["self".into()]), company, span);
            }
            if en.actions.iter().any(|a| a.name == n) || en.methods.iter().any(|f| f.name == n) {
                return T::Unknown;
            }
            match n {
                "id" => return T::Num(Num::Int),
                "created_at" | "updated_at" => return T::DateTime,
                "created_by" | "updated_by" => return T::Ent("User".into()),
                "version" => return T::Num(Num::Int),
                "history" => {
                    self.error(span, "`history` is not available in expressions: read it through the API (`GET /v1/records/{entity}/{id}/history`)");
                    return T::Unknown;
                }
                _ => {}
            }
        }
        if self.m.entity(n).is_some() {
            return T::Table(n.to_string());
        }
        if self.m.variant(n).is_some() {
            return T::Variant(n.to_string());
        }
        if let Some(c) = self.m.constant(n) {
            if let Some(t) = &c.ty {
                return self.decl_ty(t, &["self".into()]);
            }
            // without a type: the type of its value (once, a cycle is unknown)
            if let Some(t) = self.const_types.get(n) {
                return t.clone();
            }
            self.const_types.insert(n.to_string(), T::Unknown);
            let scopes = std::mem::replace(&mut self.scopes, vec![Default::default()]);
            let entity = self.entity.take();
            let diags = self.diags.len();
            let unknowns = self.unknowns.len();
            let t = self.infer(&c.value);
            // its own errors and holes are reported where it is declared
            self.diags.truncate(diags);
            self.unknowns.truncate(unknowns);
            self.scopes = scopes;
            self.entity = entity;
            self.const_types.insert(n.to_string(), t.clone());
            return t;
        }
        // a function is called, never read as a value: `on=today` is no date
        if self.m.function(n).is_some() || BUILTIN_FNS.contains(&n) {
            self.error(span, format!("`{n}` is a function: call it, `{n}()`"));
            return T::Unknown;
        }
        if self.m.event(n).is_some() {
            return T::Unknown;
        }
        if self.currencies.contains(n) {
            return T::Ent("Currency".into());
        }
        if self.units.contains_key(n) {
            return T::Ent("Uom".into());
        }
        if self.m.role(n).is_some() {
            return T::Role;
        }
        if [
            "Text",
            "Code",
            "Int",
            "Decimal",
            "Money",
            "Qty",
            "Price",
            "DateRange",
        ]
        .contains(&n)
        {
            return T::Unknown;
        }
        self.error(span, format!("unknown name `{n}`"));
        T::Unknown
    }

    /// Type of `receiver.field` for an entity field, rebased on the receiver's path.
    fn member_type(
        &mut self,
        entity: &str,
        field: &str,
        receiver: Option<Vec<String>>,
        company: Option<Vec<String>>,
        span: Span,
    ) -> T {
        self.record_read(entity, field, span);
        if self.m.entity(entity).is_some_and(|e| e.is_ledger) {
            self.record_read(entity, "*", span);
        }
        let Some(e) = self.m.entity(entity) else {
            return T::Unknown;
        };
        let Some(f) = self.m.find_field(e, field) else {
            return T::Unknown;
        };
        let local = if let Some(ty) = &f.ty {
            let saved_entity = self.entity;
            let saved_scopes = std::mem::replace(&mut self.scopes, vec![HashMap::new()]);
            self.entity = Some(e);
            let t = self.decl_ty_field(ty, f.per_company);
            self.entity = saved_entity;
            self.scopes = saved_scopes;
            t
        } else if f.formula.is_some() {
            self.formula_type(e, f)
        } else {
            T::Unknown
        };
        let mut t = self.rebase(local, receiver.as_deref(), company.as_deref());
        // a `T? required when …` field stays optional: it is required only in some states,
        // and a read must say what it does when the value is missing (`??`, `if let`)
        // collections of children carry the fact `child.<back-ref> == receiver`
        if let T::Coll { elem, set, .. } = &t {
            if let (T::Ent(child), Some(rp)) = (elem.as_ref(), &receiver) {
                if let Some(back) = self.back_ref(e, f, child) {
                    let facts = vec![Fact {
                        rel: vec![back],
                        target: rp.clone(),
                    }];
                    t = T::Coll {
                        elem: elem.clone(),
                        set: *set,
                        facts,
                    };
                }
            }
        }
        let _ = span;
        t
    }

    /// The field of `child` that points back to the owner of the collection field `f`.
    fn back_ref(&self, owner: &Entity, f: &Field, child: &str) -> Option<String> {
        if let Some(v) = &f.via {
            return Some(v.clone());
        }
        let ce = self.m.entity(child)?;
        ce.fields
            .iter()
            .find(|cf| {
                match cf.ty.as_ref().map(|t| match t {
                    Ty::Optional(i) => i.as_ref(),
                    other => other,
                }) {
                    Some(Ty::Path { segments, .. }) => {
                        segments.len() == 1
                            && (segments[0] == owner.name || owner.traits.contains(&segments[0]))
                    }
                    _ => false,
                }
            })
            .map(|cf| cf.name.clone())
    }

    /// Inferred type of an untyped formula, relative to its own entity (`self`).
    fn formula_type(&mut self, e: &'m Entity, f: &'m Field) -> T {
        let key = (e.name.clone(), f.name.clone());
        if let Some(t) = self.formula_cache.get(&key) {
            return t.clone();
        }
        if self.in_progress.contains(&key) {
            // the formula depends on itself: its type cannot come from its own value
            self.cyclic.insert(key, f.span);
            return T::Unknown;
        }
        if self.in_progress.len() >= MAX_FORMULA_CHAIN {
            // each step is a recursion of the checker: a chain of thousands would overflow
            // its stack
            self.too_deep.insert(key, f.span);
            return T::Unknown;
        }
        self.in_progress.insert(key.clone());
        let saved = (
            self.entity,
            std::mem::replace(&mut self.scopes, vec![HashMap::new()]),
            std::mem::take(&mut self.facts),
            std::mem::take(&mut self.narrowed),
            self.company_ctx,
            self.in_formula,
        );
        self.entity = Some(e);
        self.company_ctx = f.per_company;
        self.in_formula = !crate::query_formula(&f.name);
        let saved_current = self.current.replace((e.name.clone(), f.name.clone()));
        let n = self.diags.len();
        let t = self.infer(f.formula.as_ref().unwrap());
        self.current = saved_current;
        self.diags.truncate(n); // reported when the entity itself is checked
        self.entity = saved.0;
        self.scopes = saved.1;
        self.facts = saved.2;
        self.narrowed = saved.3;
        self.company_ctx = saved.4;
        self.in_formula = saved.5;
        self.in_progress.remove(&key);
        self.formula_cache.insert(key, t.clone());
        t
    }

    /// Replace `self` in unit paths with the receiver's path, `company` with the company.
    fn rebase(&self, t: T, receiver: Option<&[String]>, company: Option<&[String]>) -> T {
        let re = |u: Unit| -> Unit {
            match u {
                Unit::Path(p) => {
                    let root = p[0].as_str();
                    let (prefix, rest): (Option<Vec<String>>, &[String]) = match root {
                        "self" => (receiver.map(|r| r.to_vec()), &p[1..]),
                        "company" => (
                            Some(
                                company
                                    .map(|c| c.to_vec())
                                    .unwrap_or_else(|| vec!["current".into(), "company".into()]),
                            ),
                            &p[1..],
                        ),
                        "owner" => (
                            receiver
                                .filter(|r| r.len() > 1)
                                .map(|r| r[..r.len() - 1].to_vec()),
                            &p[1..],
                        ),
                        "current" => (Some(vec![]), &p[..]),
                        _ => (Some(vec![]), &p[..]),
                    };
                    match prefix {
                        Some(mut pre) => {
                            pre.extend(rest.iter().cloned());
                            Unit::Path(self.normalize(pre))
                        }
                        None => Unit::Unknown,
                    }
                }
                other => other,
            }
        };
        map_units(t, &re)
    }

    /// Whether the name `env` is the environment here (not a local or a field called `env`).
    fn is_env(&self, n: &str) -> bool {
        self.local(n).is_none()
            && self
                .entity
                .is_none_or(|en| self.m.find_field(en, n).is_none())
    }

    /// `env.NAME`: a variable of typerule.toml, read where its value may differ from one place
    /// the app runs to another (actions, reactions, scripts), never where a value must be the
    /// same every time (formulas, checks, functions, constants), and never if it is a secret.
    fn env_var(&mut self, name: &str, span: Span) -> T {
        let Some(v) = self.m.manifest.var(name) else {
            self.error(
                span,
                format!("`env.{name}`: typerule.toml declares no variable {name} ([vars])"),
            );
            return T::Unknown;
        };
        if v.secret {
            self.error(span, format!("{name} is a secret: the code cannot read it (a connection of typerule.toml uses it for its credentials)"));
            return T::Unknown;
        }
        if self.in_formula || self.context.starts_with("fn ") || self.context.starts_with("const ")
        {
            self.error(span, format!("`env.{name}` is not allowed here: its value depends on where the app runs, and formulas, checks, functions and constants must give the same result everywhere (read it in an action or a reaction)"));
        }
        match v.ty {
            typerule_sema::manifest::VarType::Text => T::text(),
            typerule_sema::manifest::VarType::Integer => T::Num(Num::Int),
            typerule_sema::manifest::VarType::Decimal => T::Num(Num::Decimal),
            typerule_sema::manifest::VarType::Boolean => T::Bool,
        }
    }

    /// The value `on OrderIn rejected as r:` gets: `r.message` (the body as it came), `r.key`,
    /// `r.at` (when it came), `r.attempts` and `r.error`.
    fn rejected_type(&mut self, r: &typerule_ir::Reaction) -> T {
        if !self.m.inbounds.iter().any(|i| i.name == r.entity) {
            self.error(
                r.span,
                format!(
                    "no inbound `{}`: `on … rejected` is about the messages of an inbound",
                    r.entity
                ),
            );
        }
        T::Tuple(vec![
            (Some("message".to_string()), T::text()),
            (Some("key".to_string()), T::text()),
            (Some("at".to_string()), T::DateTime),
            (Some("attempts".to_string()), T::Num(Num::Int)),
            (Some("error".to_string()), T::text()),
        ])
    }

    /// The value an outcome reaction gets (`on OrderShipped delivered as d:`): `d.event` (its
    /// fields), `d.at`, `d.attempts`, `d.status` (the HTTP status or SMTP reply), `d.response`
    /// (the beginning of the answer) and, when it failed, `d.error`. The event must have an
    /// `outbound`, else nothing would ever deliver it.
    fn outcome_type(&mut self, r: &typerule_ir::Reaction) -> T {
        let m = self.m;
        let Some(ev) = m.events.iter().find(|e| e.name == r.entity) else {
            self.error(
                r.span,
                format!("no event `{}`: `on … delivered` and `on … failed` are about the delivery of an event", r.entity),
            );
            return T::Unknown;
        };
        if !m.outbounds.iter().any(|o| o.event == ev.name) {
            self.error(
                r.span,
                format!("`{}` has no `outbound`: nothing delivers it, so it is never delivered or failed (add `outbound {} via <connection>`)", ev.name, ev.name),
            );
        }
        let fields: Vec<(Option<String>, T)> = ev
            .fields
            .iter()
            .map(|(n, ty)| (Some(n.clone()), self.decl_ty(ty, &["self".into()])))
            .collect();
        let mut out = vec![
            (Some("event".to_string()), T::Tuple(fields)),
            (Some("at".to_string()), T::DateTime),
            (Some("attempts".to_string()), T::Num(Num::Int)),
            (
                Some("status".to_string()),
                T::Opt(Box::new(T::Num(Num::Int))),
            ),
            (Some("response".to_string()), T::Opt(Box::new(T::text()))),
        ];
        if matches!(r.trigger, Trigger::Failed | Trigger::Held) {
            out.push((Some("error".to_string()), T::text()));
        }
        // why it was not sent
        if matches!(r.trigger, Trigger::Expired | Trigger::Skipped) {
            out.push((Some("reason".to_string()), T::text()));
            return T::Tuple(out);
        }
        let o = m.outbounds.iter().find(|o| o.event == ev.name);
        if r.trigger == Trigger::Held
            && !o
                .and_then(|o| m.manifest.connection(&o.connection))
                .is_some_and(|c| c.holds())
        {
            self.error(r.span, format!("`{}` is never held: say which answers of its connection wait for a person, `hold_on = [428]` in typerule.toml", ev.name));
        }
        self.answer_fields(o, &mut out);
        // `reply T` on the outbound: the answer, read (none when it does not fit)
        if let Some(t) = o.and_then(|o| o.reply.clone()) {
            let t = if t == "File" {
                T::Text("File")
            } else {
                T::Ent(t)
            };
            out.push((Some("reply".to_string()), T::Opt(Box::new(t))));
        }
        T::Tuple(out)
    }

    /// `record X from json:` (and `from xml`, `from csv(…)`, `from fixed`): a record, a known
    /// format with known options, fields of types the format can hold, each `at` in the syntax
    /// of the format; `at`, `format`, `decimals` and `ns` only there.
    fn check_record_format(&mut self, e: &'m Entity) {
        use typerule_ir::formats::{self, Column, Kind, Step};
        let m = self.m;
        let Some(fmt) = e.format.as_deref() else {
            for f in &e.fields {
                let what = if f.at.is_some() {
                    "`at` says where a field is in a document or a file"
                } else if f.pattern.is_some() {
                    "`format` says how a value is written in a document or a file"
                } else if f.decimals.is_some() {
                    "`decimals` says how a number is written in a document or a file"
                } else if f.id_key.is_some() {
                    "`key` says where the id of an object is in a document"
                } else {
                    continue;
                };
                self.error(f.span, format!("{what}: only in a record `from` a format (`record {} from json:`, `from xml`, `from csv`, `from fixed`)", e.name));
            }
            for n in &e.namespaces {
                self.error(n.span, format!("`ns` declares a prefix of the paths of a record `from xml` (`record {} from xml:`)", e.name));
            }
            return;
        };
        if e.kind != typerule_ir::EntityKind::Record {
            self.error(e.span, format!("only a `record` is read from a format: `record {} from {fmt}:` (an entity has an identity and a history)", e.name));
            return;
        }
        if !formats::FORMATS.contains(&fmt) {
            self.error(
                e.span,
                format!("`{fmt}` is not a format TypeRule reads (json, form, xml, csv, fixed)"),
            );
            return;
        }
        let opts = match formats::options(e) {
            Ok(o) => o,
            Err((span, why)) => {
                self.error(span, why);
                formats::Options::default()
            }
        };
        // the prefixes of a record `from xml`: its own `ns` lines (`xml:` is always bound)
        let mut prefixes: HashSet<Option<&str>> = HashSet::new();
        for n in &e.namespaces {
            if fmt != "xml" {
                self.error(n.span, format!("`ns` declares a prefix of the paths of a record `from xml`, not `from {fmt}`"));
            } else if n.uri.trim().is_empty() {
                self.error(n.span, "`ns` binds a prefix to the name of a namespace: `ns cbc \"urn:oasis:names:specification:ubl:schema:xsd:CommonBasicComponents-2\"`");
            } else if matches!(n.prefix.as_deref(), Some("xml" | "xmlns")) {
                self.error(n.span, "`xml` and `xmlns` are prefixes of XML itself");
            } else if !prefixes.insert(n.prefix.as_deref()) {
                let which = n
                    .prefix
                    .as_deref()
                    .map_or("the default namespace".to_string(), |p| format!("`{p}`"));
                self.error(n.span, format!("{which} is declared twice"));
            }
        }
        let declared = |q: &str| match formats::prefix(q) {
            None | Some("xml") => true,
            Some(p) => prefixes.contains(&Some(p)),
        };
        if let Some(root) = &opts.root {
            if !declared(root) {
                let span = e
                    .format_options
                    .iter()
                    .find(|o| o.name == "root")
                    .map_or(e.span, |o| o.span);
                self.error(span, format!("`root=\"{root}\"`: the prefix `{}` is not declared (`ns {} \"…\"` in the record)", formats::prefix(root).unwrap_or_default(), formats::prefix(root).unwrap_or_default()));
            }
        }
        let fields = formats::fields(m, e);
        let columns = formats::columns(&fields, opts.header);
        let mut seen_columns: HashMap<Column, &str> = HashMap::new();
        let mut ranges: Vec<((usize, usize), &str)> = Vec::new();
        for (i, f) in fields.iter().enumerate() {
            let Some(ty) = &f.ty else { continue };
            let here = format!("`{}.{}`", e.name, f.name);
            let k = match formats::kind(m, ty, fmt) {
                Ok(k) => Some(k),
                Err(why) => {
                    self.error(f.span, format!("{here}: {why}"));
                    None
                }
            };
            // what a single value is: the items of a list
            let item = k.as_ref().map(|k| match k.unopt() {
                Kind::List(i) => i.unopt().clone(),
                k => k.clone(),
            });
            // `key "id"`, `format "text"`: check/formats.rs
            self.check_document_field(e, f, fmt, k.as_ref(), item.as_ref());
            match fmt {
                "multipart" => {
                    if let Some(p) = &f.at {
                        if p.is_empty() || p.chars().any(|c| c.is_control() || c == '"') {
                            self.error(f.span, format!("`at \"{p}\"`: the name of the part"));
                        }
                    }
                }
                "json" | "form" => {
                    if let Some(p) = &f.at {
                        if p.is_empty() || p.split('.').any(|k| k.is_empty()) {
                            self.error(f.span, format!("`at \"{p}\"`: keys separated by dots (`shipping.zip`)"));
                        }
                    }
                }
                "xml" => match formats::xml_path(f) {
                    Err(why) => self.error(f.span, why),
                    Ok(steps) => {
                        for s in &steps {
                            if let Step::Element(q) | Step::Attribute(q) = s {
                                if !declared(q) {
                                    let p = formats::prefix(q).unwrap_or_default();
                                    self.error(f.span, format!("`at \"{}\"`: the prefix `{p}` is not declared (`ns {p} \"…\"` in `{}`: each record declares the prefixes of its paths)", f.at.as_deref().unwrap_or_default(), e.name));
                                }
                            }
                        }
                        let attribute = steps.iter().any(|s| matches!(s, Step::Attribute(_)));
                        let own_text = !steps.iter().any(|s| matches!(s, Step::Element(_)));
                        match &item {
                            Some(Kind::Record(_)) if attribute || own_text => self.error(f.span, format!("{here}: a record is an element, not an attribute or the text of this one")),
                            _ if matches!(k.as_ref().map(|k| k.unopt()), Some(Kind::List(_))) && !steps.iter().any(|s| matches!(s, Step::Element(_))) => self.error(f.span, format!("{here}: a list is repeated elements: `at \"Item\"` or `at \"Item/@id\"`")),
                            _ => {}
                        }
                    }
                },
                "csv" => match &columns[i] {
                    Err(why) => self.error(f.span, why.clone()),
                    Ok(c) => {
                        if let Some(other) = seen_columns.insert(c.clone(), &f.name) {
                            self.error(f.span, format!("{here}: column {c} is already `{other}`"));
                        }
                    }
                },
                _ => match f.at.as_deref() {
                    None => self.error(f.span, format!("{here}: a field of a fixed-width line says its columns: `at \"11..20\"` (from 1, both included)")),
                    Some(at) => match formats::range(at) {
                        Err(why) => self.error(f.span, why),
                        Ok(r) => {
                            if let Some((o, other)) = ranges.iter().find(|(o, _)| o.0 <= r.1 && r.0 <= o.1) {
                                self.error(f.span, format!("{here}: columns {}..{} overlap those of `{other}` ({}..{})", r.0, r.1, o.0, o.1));
                            }
                            ranges.push((r, &f.name));
                            if let Some(len) = opts.length.filter(|l| *l < r.1) {
                                self.error(f.span, format!("{here}: columns {}..{} go past the end of the record (`length={len}`)", r.0, r.1));
                            }
                            if item == Some(Kind::Decimal) && f.decimals.is_none() {
                                self.error(f.span, format!("{here}: a number with decimals in a fixed-width line says how many of its digits are decimals: `decimals 2` (`0001250` is 12.50)"));
                            }
                        }
                    },
                },
            }
            if f.pattern.as_deref() == Some("base64") {
                if fmt != "json" {
                    self.error(f.span, format!("{here}: `format \"base64\"` reads a value written in base64 inside a JSON document (`record {} from json:`)", e.name));
                } else if !matches!(item, Some(Kind::Text | Kind::Record(_)) | None) {
                    self.error(f.span, format!("{here}: `format \"base64\"` holds text, or a record (or a list of them) written in JSON"));
                }
            } else if let Some(p) = f
                .pattern
                .as_deref()
                .filter(|p| matches!(*p, "packed" | "zoned"))
            {
                if fmt != "fixed" || !matches!(opts.encoding, formats::Encoding::Ebcdic(_)) {
                    self.error(f.span, format!("{here}: `{p}` numbers are in fixed-width files in EBCDIC: `record {} from fixed(encoding=\"ibm-280\")`", e.name));
                } else if !matches!(item, Some(Kind::Int | Kind::Decimal) | None) {
                    self.error(
                        f.span,
                        format!("{here}: `{p}` is a way of writing an `Int` or a `Decimal`"),
                    );
                }
            } else if f.pattern.as_deref() == Some("text") {
                // checked with the other options of documents
            } else if let Some(p) = &f.pattern {
                match &item {
                    Some(Kind::Date | Kind::DateTime) => {
                        let bad = chrono::format::StrftimeItems::new(p)
                            .any(|i| matches!(i, chrono::format::Item::Error));
                        if bad || p.is_empty() {
                            self.error(f.span, format!("`format \"{p}\"`: a pattern of dates: `%d/%m/%Y`, `%Y%m%d`, `%d.%m.%Y %H:%M`"));
                        }
                    }
                    Some(Kind::Bool) => {
                        let ok = p.split_once('/').is_some_and(|(t, f)| {
                            !t.is_empty() && !f.is_empty() && t != f && !f.contains('/')
                        });
                        if !ok {
                            self.error(f.span, format!("`format \"{p}\"`: the text of true and of false: `format \"S/N\"`, `format \"Y/N\"`"));
                        }
                    }
                    Some(_) => self.error(
                        f.span,
                        format!(
                            "{here}: `format` says how a date, an instant or a boolean is written"
                        ),
                    ),
                    None => {}
                }
            }
            if let Some(d) = f.decimals {
                if item.is_some() && item != Some(Kind::Decimal) {
                    self.error(
                        f.span,
                        format!("{here}: `decimals` says how a `Decimal` is written"),
                    );
                } else if d > 28 {
                    self.error(f.span, format!("{here}: `decimals {d}`: at most 28"));
                }
            }
        }
    }

    /// The block of `outbound E via c as e:`: `e` is the event (its fields), the code reads but
    /// never writes, and its last expression is the request for the connection's kind
    /// (`post`, `put`, `patch`, `delete` over HTTP, `email` over SMTP). `reply` names a record
    /// `from json`.
    fn check_outbound_block(
        &mut self,
        o: &'m typerule_ir::Outbound,
        ev: &'m typerule_ir::Event,
        binding: &str,
        body: Option<&'m Expr>,
        kind: &str,
    ) {
        let fields: Vec<(Option<String>, T)> = ev
            .fields
            .iter()
            .map(|(n, ty)| (Some(n.clone()), self.decl_ty(ty, &["self".into()])))
            .collect();
        let saved = std::mem::replace(&mut self.context, format!("outbound {}", o.event));
        self.entity = None;
        self.push();
        // a batch: the binding is the list of its events
        if let Some((n, within)) = &o.batch {
            if !(1..=1000).contains(n) {
                self.error(o.span, "`batch N`: from 1 to 1000 events in one request");
            }
            if let Some(w) = within {
                let t = self.infer(w);
                if !matches!(t, T::Duration | T::Unknown)
                    || !matches!(w.kind, ExprKind::Quantity { .. })
                {
                    self.error(
                        w.span,
                        "`within` takes a fixed duration: `within 30 seconds`",
                    );
                }
            }
            if o.policy.ordered.is_some() || o.policy.key.is_some() {
                self.error(o.span, "a batch has no `ordered by` nor `key`: its events go together (`latest by` keeps only the newest of each)");
            }
            if o.reply.is_some() {
                self.error(
                    o.span,
                    "a batch has no `reply`: its answer is about all of its events",
                );
            }
            if body.is_none() {
                self.error(o.span, "a batch is sent by its block: it builds one request from the list of its events");
            }
        }
        // a `publish`: the record by its own name too
        if let Some(p) = &o.publishes {
            if let Some((_, t)) = fields.iter().find(|(k, _)| k.as_deref() == Some("record")) {
                self.bind(p, t.clone());
            }
        }
        // the lines of policy are about each event; the code of a batch, about the list
        self.bind(binding, T::Tuple(fields.clone()));
        self.check_policy(o);
        // the block also reads the idempotency key sent (a field of the same name wins)
        let mut fields = fields;
        for k in ["idempotency_key", "idempotency_uuid"] {
            if !fields.iter().any(|(n, _)| n.as_deref() == Some(k)) {
                fields.push((Some(k.to_string()), T::Text("Text")));
            }
        }
        self.bind(binding, T::Tuple(fields.clone()));
        if o.batch.is_some() {
            self.bind(binding, T::list(T::Tuple(fields)));
        }
        if let Some(body) = body {
            self.infer(body);
        }
        self.pop();
        self.context = saved;
        let Some(body) = body else {
            return;
        };
        let ExprKind::Block(stmts) = &body.kind else {
            return;
        };
        // no write: the block only builds what is sent
        let mut w = Vec::new();
        writes(self.m, stmts, &mut w);
        for span in w {
            self.error(span, "the block of an `outbound` builds the request: it does not write (do it in the transaction that emits the event, or in `on … delivered`)");
        }
        // the last statement is the request, or an `if … else …` each branch of which ends so
        fn ends_with(stmts: &[typerule_ir::Stmt], ok: &dyn Fn(&str) -> bool) -> bool {
            match stmts.last().map(|s| &s.kind) {
                Some(StmtKind::Expr(e)) => match &e.kind {
                    ExprKind::Call { callee, .. } => {
                        matches!(&callee.kind, ExprKind::Name(n) if ok(n))
                    }
                    _ => false,
                },
                Some(StmtKind::If {
                    then,
                    otherwise: Some(o),
                    ..
                }) => ends_with(then, ok) && ends_with(o, ok),
                _ => false,
            }
        }
        let fits = ends_with(stmts, &|n| match kind {
            "http" => matches!(
                n,
                "post"
                    | "put"
                    | "patch"
                    | "delete"
                    | "get"
                    | "head"
                    | "soap"
                    | "graphql"
                    | "upload"
            ),
            "smtp" => n == "email",
            "sftp" | "ftp" => n == "write",
            "postgres" | "mysql" | "sqlserver" | "odbc" => n == "insert",
            "printer" => n == "print",
            _ => false,
        });
        if !fits {
            let what = match kind {
                "smtp" => "`email(to=…, subject=…, body=…)`",
                "sftp" | "ftp" => "the file: `write(path, content)`",
                "printer" => "what is printed: `print(content)` (ZPL or text, `zpl(…)`, or a document, `render(…)`)",
                "postgres" | "mysql" | "sqlserver" | "odbc" => {
                    "the row: `insert(table, record)`, in an exchange table agreed with the other system"
                }
                _ => "the request: `post(path, body)`, `put(…)`, `patch(…)`, `delete(path)`, `get(path)`, `head(path)`, `soap(path, body, action=…)` or `graphql(query, variables)`",
            };
            self.error(
                o.span,
                format!("the block of `outbound {}` ends with {what}", o.event),
            );
        }
        self.check_answer(o, kind);
    }

    /// `inbound Name via connection [path "…"] as m: Type:`: a record `from json`, an HTTP
    /// connection that says how its messages are signed, one handler per connection and path, a
    /// key of text; the handler is code as in an action.
    fn check_inbounds(&mut self) {
        let m = self.m;
        for (n, i) in m.inbounds.iter().enumerate() {
            // what `pull "…"` names on it: a path, files, a table, a mailbox
            let pulls = m
                .manifest
                .connection(&i.connection)
                .map(|c| c.pulls())
                .unwrap_or("path");
            // the same messages taken twice: two pulls of the same thing of a connection, or a
            // message sent to a path another inbound already takes (pulls of different tables,
            // files, mailboxes or paths of one connection are each their own)
            let earlier = &m.inbounds[..n];
            let same = |j: &&Inbound| j.connection == i.connection;
            if let Some(p) = &i.pull {
                if let Some(j) = earlier
                    .iter()
                    .filter(same)
                    .find(|j| j.pull.as_ref().is_some_and(|q| q.path == p.path))
                {
                    let what = match pulls {
                        "files" => "the files",
                        "table" => "the table",
                        "mailbox" => "the mailbox",
                        "queue" => "the queue",
                        _ => "the path",
                    };
                    self.error(
                        i.span,
                        format!(
                            "`{}` already pulls {what} \"{}\" of `{}`",
                            j.name, p.path, i.connection
                        ),
                    );
                }
            }
            // no path and `path "/"` are both the root of the connection
            let root = |p: &Option<String>| p.as_deref().filter(|p| *p != "/").map(str::to_string);
            let pushed_twice = earlier
                .iter()
                .filter(same)
                .any(|j| (i.pull.is_none() || j.pull.is_none()) && root(&j.path) == root(&i.path));
            if pushed_twice {
                self.error(
                    i.span,
                    format!(
                        "another inbound already takes the messages of `{}` at {}",
                        i.connection,
                        i.path.as_deref().unwrap_or("/")
                    ),
                );
            }
            match m.manifest.connection(&i.connection) {
                None => self.error(i.span, format!("no connection `{}` in typerule.toml ([connections.{}])", i.connection, i.connection)),
                Some(c) if c.kind_name() == "smtp" => self.error(i.span, format!("`{}` sends emails: a mailbox is read with an imap connection", i.connection)),
                Some(c) if c.kind_name() == "printer" => self.error(i.span, format!("`{}` is a printer: nothing comes in from it (it takes `print(…)` at the end of an outbound)", i.connection)),
                // files, a database, a mailbox: only pulled
                Some(c) if pulls != "path" && (i.pull.is_none() || i.path.is_some()) => self.error(i.span, format!("the messages of `{}` ({}) are fetched: `inbound {} via {} as m: {}:` with `pull \"{}\" every 5 minutes`", i.connection, c.kind_name(), i.name, i.connection, i.ty, match pulls { "files" => "in/*.csv", "table" => "ORDERS", "queue" => requests::queue_example(c.queue()), _ => "INBOX" })),
                Some(_) if pulls != "path" => {}
                // a pull fetches its messages: only messages sent in prove their sender
                Some(c) if c.inbound.is_none() && (i.pull.is_none() || i.path.is_some()) => self.error(i.span, format!("`{}` does not say how its messages are signed (`inbound_signature` and `inbound_secret` in typerule.toml): without it anyone could send them", i.connection)),
                _ => {}
            }
            if let Some(p) = &i.path {
                if !p.starts_with('/') || p.contains("..") || p.chars().any(|c| c.is_whitespace()) {
                    self.error(
                        i.span,
                        format!("the path `{p}`: from `/`, no spaces, no `..`"),
                    );
                }
            }
            if !m.entity(&i.ty).is_some_and(|e| e.format.is_some()) {
                self.error(
                    i.span,
                    format!(
                        "`{}`: a message is read as a record `from json` (`record {} from json:`)",
                        i.ty, i.ty
                    ),
                );
            }
            // the record of a file of rows, of a row of a table, of a mail
            let format = m.entity(&i.ty).and_then(|e| e.format.clone());
            if i.atomic.is_some() && !matches!(format.as_deref(), Some("csv" | "fixed")) {
                self.error(i.span, format!("`atomic per …` says how the rows of a file are committed: `{}` is not a record `from csv` or `from fixed`", i.ty));
            }
            match (pulls, format.as_deref()) {
                ("table", Some(f)) if f != "json" => self.error(i.span, format!("`{}`: a row of a table is read as a record `from json`, its fields (or their `at`) the columns", i.ty)),
                ("mailbox", Some(f)) if f != "json" => self.error(i.span, format!("`{}`: a mail is read as a record `from json` (`from`, `subject`, `text`, `attachments`…)", i.ty)),
                ("queue", Some(f)) if f != "json" => self.error(i.span, format!("`{}`: a message of a queue is read as a record `from json` (`id`, `body`, `attributes`, `sent_at`)", i.ty)),
                ("path", Some("csv" | "fixed")) if i.pull.is_some() => self.error(i.span, format!("`{}`: an HTTP pull reads JSON: files of rows come from an sftp or ftp connection", i.ty)),
                _ => {}
            }
            if let Some(p) = &i.pull {
                let t = self.infer(&p.every);
                let fixed = matches!(&p.every.kind, ExprKind::Quantity { .. });
                if !matches!(t, T::Duration | T::Unknown) || !fixed {
                    self.error(
                        p.every.span,
                        "`every` takes a fixed duration: `every 5 minutes`",
                    );
                }
                match pulls {
                    "path" if !p.graphql => {
                        if !p.path.starts_with('/')
                            || p.path.contains("..")
                            || p.path.chars().any(|c| c.is_whitespace())
                        {
                            self.error(i.span, format!("the path `{}`: from `/`, no spaces, no `..` (the cursor as `{{cursor}}`)", p.path));
                        }
                    }
                    "files" => {
                        if p.path.is_empty()
                            || p.path.contains("..")
                            || p.path.starts_with('/')
                            || p.path.ends_with('/')
                        {
                            self.error(i.span, format!("`{}`: the files of a folder of the connection, a name or a pattern (`in/chiusure/*.csv`): no `..`, not from `/`", p.path));
                        }
                    }
                    "table" => {
                        if !p
                            .path
                            .chars()
                            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '$'))
                            || p.path.is_empty()
                        {
                            self.error(i.span, format!("`{}`: a table, its name only (`ORDERS`, `erp.orders`): the rows are chosen by the cursor", p.path));
                        }
                        if p.cursor.is_none() {
                            self.error(i.span, "a table is read from where the last pull stopped: say the column with `cursor m.<field>` (a growing id or a time of change)");
                        }
                        // the cursor is a column: a field of the row, read in the database
                        if let Some(c) = &p.cursor {
                            let field = match &c.kind {
                                ExprKind::Field { base, name, .. } if matches!(&base.kind, ExprKind::Name(b) if *b == i.binding) => {
                                    m.entity(&i.ty).and_then(|r| m.find_field(r, name))
                                }
                                _ => None,
                            };
                            match field {
                                None => self.error(c.span, format!("the cursor of a table is one of its columns: a field of the row, `cursor {}.<field>`", i.binding)),
                                Some(f) if typerule_ir::formats::place(f).len() > 1 => self.error(c.span, "the cursor is a column of the table, not a path (`at \"UPDATED_AT\"`)"),
                                _ => {}
                            }
                        }
                    }
                    "queue" => {
                        let q = m.manifest.connection(&i.connection).and_then(|c| c.queue());
                        if let Some(why) = requests::queue_path_wrong(q, &p.path) {
                            self.error(i.span, why);
                        }
                        if p.cursor.is_some() {
                            self.error(i.span, "a queue says itself what was taken: no `cursor` (a stream's replay id is kept by itself)");
                        }
                    }
                    _ => {
                        if p.path.is_empty() {
                            self.error(i.span, "the mailbox to read (`\"INBOX\"`)");
                        }
                    }
                }
                if pulls != "path" && p.items.is_some() {
                    self.error(i.span, "`items` reads a page of an HTTP answer");
                }
                if p.path.contains("{cursor}") && p.cursor.is_none() && pulls != "queue" {
                    self.error(
                        i.span,
                        "the path has `{cursor}`: say what it is with `cursor m.<field>`",
                    );
                }
                if let Some((page, field)) = &p.items {
                    let ok = m.entity(page).filter(|e| e.format.is_some()).and_then(|e| m.find_field(e, field)).is_some_and(|f| {
                        matches!(&f.ty, Some(Ty::List(t)) if matches!(t.as_ref(), Ty::Path { segments, .. } if segments.len() == 1 && segments[0] == i.ty))
                    });
                    if !ok {
                        self.error(i.span, format!("`items {page}.{field}`: a record `from json` whose `{field}` is a list of `{}`", i.ty));
                    }
                }
            }
            self.entity = None;
            self.context = format!("inbound {}", i.name);
            self.push();
            self.bind(&i.binding, T::Ent(i.ty.clone()));
            if let Some(c) = i.pull.as_ref().and_then(|p| p.cursor.as_ref()) {
                // a field of the page is checked with the pages (`requests.rs`)
                if requests::page_field(self.m, c, &i.binding).is_none() {
                    self.infer(c);
                }
            }
            if let Some(r) = &i.retry_for {
                let t = self.infer(r);
                if !matches!(t, T::Duration | T::Unknown)
                    || !matches!(r.kind, ExprKind::Quantity { .. })
                {
                    self.error(
                        r.span,
                        "`retry for` takes a fixed duration: `retry for 1 hour`",
                    );
                }
            }
            if let Some(b) = &i.backoff {
                let ok = match &b.kind {
                    ExprKind::Binary { lhs, rhs, .. } => {
                        matches!(lhs.kind, ExprKind::Quantity { .. })
                            && matches!(rhs.kind, ExprKind::Quantity { .. })
                    }
                    _ => false,
                };
                self.infer(b);
                if !ok {
                    self.error(
                        b.span,
                        "`backoff` takes two fixed durations: `backoff 30 seconds .. 10 minutes`",
                    );
                }
                if i.retry_for.is_none() {
                    self.error(
                        b.span,
                        "`backoff` is the wait between the tries of `retry for`",
                    );
                }
            }
            if let Some(o) = &i.ordered {
                self.infer(o);
            }
            if let Some((k, u)) = &i.latest {
                self.infer(k);
                let t = self.infer(u);
                if !matches!(
                    t.unopt(),
                    T::Date | T::DateTime | T::Num(_) | T::Text(_) | T::Unknown
                ) {
                    self.error(u.span, "`using` says which message is newer: a date, an instant, a number or a text that sorts (`m.updated_at`)");
                }
                if i.ordered.is_some() {
                    self.error(k.span, "an inbound has `ordered by` or `latest by`: the newest only, or every one in order");
                }
            }
            if let Some(k) = &i.key {
                let t = self.infer(k);
                if !matches!(t.unopt(), T::Text(_) | T::Num(_) | T::Unknown) {
                    self.error(
                        k.span,
                        "`key` is text (or a number): what tells two messages apart",
                    );
                }
            }
            self.check_inbound_asks(i, pulls);
            self.stmts(&i.body);
            self.pop();
        }
    }

    /// `endpoint GET|POST "/path" via c as q: Query -> Answer:`: records `from json`, an HTTP
    /// connection that signs, one per method and path; the block ends with the answer; a `GET`
    /// writes nothing.
    fn check_endpoints(&mut self) {
        let m = self.m;
        let mut seen: HashSet<(String, String, String)> = HashSet::new();
        for ep in &m.endpoints {
            if !["GET", "POST"].contains(&ep.method.as_str()) {
                self.error(
                    ep.span,
                    format!(
                        "`{}`: an endpoint answers a GET (it reads) or a POST (it writes)",
                        ep.method
                    ),
                );
            }
            if !ep.path.starts_with('/')
                || ep.path.contains("..")
                || ep.path.chars().any(|c| c.is_whitespace())
            {
                self.error(
                    ep.span,
                    format!("the path `{}`: from `/`, no spaces, no `..`", ep.path),
                );
            }
            if !seen.insert((ep.connection.clone(), ep.method.clone(), ep.path.clone())) {
                self.error(
                    ep.span,
                    format!(
                        "another endpoint already answers {} {} of `{}`",
                        ep.method, ep.path, ep.connection
                    ),
                );
            }
            if ep.method == "POST"
                && m.inbounds.iter().any(|i| {
                    i.connection == ep.connection && i.path.as_deref().unwrap_or("") == ep.path
                })
            {
                self.error(
                    ep.span,
                    format!(
                        "an inbound already takes the messages of `{}` at {}",
                        ep.connection, ep.path
                    ),
                );
            }
            match m.manifest.connection(&ep.connection) {
                None => self.error(ep.span, format!("no connection `{}` in typerule.toml ([connections.{}])", ep.connection, ep.connection)),
                Some(c) if c.kind_name() != "http" => self.error(ep.span, format!("`{}` is not an HTTP connection", ep.connection)),
                Some(c) if c.inbound.is_none() => self.error(ep.span, format!("`{}` does not say how its requests are signed (`inbound_signature` and `inbound_secret` in typerule.toml): without it anyone could call it", ep.connection)),
                _ => {}
            }
            for t in [&ep.query, &ep.answer] {
                if !m.entity(t).is_some_and(|e| e.format.is_some()) {
                    self.error(
                        ep.span,
                        format!("`{t}`: a request and an answer are records `from json`"),
                    );
                }
            }
            if m.entity(&ep.answer)
                .and_then(|e| e.format.as_deref())
                .is_some_and(|f| !matches!(f, "json" | "xml"))
            {
                self.error(
                    ep.span,
                    format!(
                        "`{}`: an endpoint answers a record `from json` or `from xml`",
                        ep.answer
                    ),
                );
            }
            self.entity = None;
            self.context = format!("endpoint {} {}", ep.method, ep.path);
            self.push();
            self.bind(&ep.binding, T::Ent(ep.query.clone()));
            if let Some(k) = &ep.key {
                self.infer(k);
            }
            let t = self.infer(&ep.body);
            self.pop();
            if !matches!(t.unopt(), T::Unknown) && t.unopt() != &T::Ent(ep.answer.clone()) {
                self.error(
                    ep.span,
                    format!(
                        "the block of the endpoint ends with its answer, a `{}`",
                        ep.answer
                    ),
                );
            }
            if ep.method == "GET" {
                if let ExprKind::Block(stmts) = &ep.body.kind {
                    let mut w = Vec::new();
                    writes(self.m, stmts, &mut w);
                    for span in w {
                        self.error(
                            span,
                            "a GET endpoint only reads: a write goes in a POST (or an `inbound`)",
                        );
                    }
                }
            }
        }
    }

    /// The lines of policy of an outbound: fixed durations, an integer of attempts, a window of
    /// two times of day, a condition, a key of text.
    fn check_policy(&mut self, o: &'m typerule_ir::Outbound) {
        let p = &o.policy;
        let fixed = |e: &Expr| -> bool {
            fn lit(e: &Expr) -> bool {
                match &e.kind {
                    ExprKind::Lit(_) | ExprKind::Quantity { .. } => true,
                    ExprKind::Binary { lhs, rhs, .. } => lit(lhs) && lit(rhs),
                    _ => false,
                }
            }
            lit(e)
        };
        for (what, e) in [
            ("retry for", &p.retry_for),
            ("expires after", &p.expires),
            ("delay", &p.delay),
        ] {
            if let Some(e) = e {
                let t = self.infer(e);
                if !matches!(t, T::Duration | T::Unknown) || !fixed(e) {
                    self.error(
                        e.span,
                        format!("`{what}` takes a fixed duration: `3 days`, `2 hours`"),
                    );
                }
            }
        }
        if let Some(e) = &p.retry_times {
            if !matches!(&e.kind, ExprKind::Lit(Lit::Number(n)) if n.parse::<u32>().is_ok_and(|n| n >= 1))
            {
                self.error(e.span, "`retry N times`: N is a whole number from 1");
            }
        }
        if let Some(e) = &p.backoff {
            let ok = matches!(&e.kind, ExprKind::Binary { op: BinOp::Range, lhs, rhs } if {
                let (a, b) = (self.infer(lhs), self.infer(rhs));
                matches!(a, T::Duration | T::Unknown) && matches!(b, T::Duration | T::Unknown) && fixed(lhs) && fixed(rhs)
            });
            if !ok {
                self.error(
                    e.span,
                    "`backoff` takes two fixed durations: `backoff 30 seconds .. 1 hour`",
                );
            }
        }
        if let Some(e) = &p.window {
            let time = |x: &Expr| matches!(&x.kind, ExprKind::Lit(Lit::Str(s)) if chrono::NaiveTime::parse_from_str(s, "%H:%M").is_ok());
            let ok = matches!(&e.kind, ExprKind::Binary { op: BinOp::Range, lhs, rhs } if time(lhs) && time(rhs));
            if !ok {
                self.error(e.span, "`window` takes two times of day: `window \"02:00\" .. \"04:00\"` (in the project's zone)");
            }
        }
        if let Some(e) = &p.unless {
            let t = self.infer(e);
            if !matches!(t.unopt(), T::Bool | T::Unknown) {
                self.error(
                    e.span,
                    "`unless` takes a condition: `unless e.order.state is Cancelled`",
                );
            }
        }
        if let Some(e) = &p.key {
            let t = self.infer(e);
            if !matches!(t.unopt(), T::Text(_) | T::Unknown) {
                self.error(e.span, "`key` is text: `key f\"ship-{e.order.number}\"`");
            }
        }
        for e in [&p.ordered, &p.latest].into_iter().flatten() {
            self.infer(e);
        }
    }

    /// `outbound Event via connection`: the event and the connection exist, one outbound per
    /// event, and an email event has what an email needs.
    fn check_outbounds(&mut self) {
        let m = self.m;
        let mut seen: HashSet<&str> = HashSet::new();
        for o in &m.outbounds {
            let Some(ev) = m.events.iter().find(|e| e.name == o.event) else {
                self.error(
                    o.span,
                    format!(
                        "no event `{}` (declare it with `event {}(…)`)",
                        o.event, o.event
                    ),
                );
                continue;
            };
            if !seen.insert(o.event.as_str()) {
                self.error(
                    o.span,
                    format!(
                        "`{}` already has an outbound: an event goes out by one connection",
                        o.event
                    ),
                );
            }
            let Some(c) = m.manifest.connection(&o.connection) else {
                self.error(
                    o.span,
                    format!(
                        "no connection `{}` in typerule.toml ([connections.{}])",
                        o.connection, o.connection
                    ),
                );
                continue;
            };
            if let Some(binding) = &o.binding {
                self.check_outbound_block(o, ev, binding, o.body.as_ref(), c.kind_name());
            }
            match &c.kind {
                typerule_sema::manifest::ConnectionKind::Http { .. } => {
                    if let Some(p) = &o.path {
                        if !p.starts_with('/')
                            || p.contains("..")
                            || p.contains("://")
                            || p.chars().any(|c| c.is_whitespace())
                        {
                            self.error(o.span, format!("the path `{p}` is a path of the connection's url: from `/`, no spaces, no `..`"));
                        }
                    }
                }
                typerule_sema::manifest::ConnectionKind::Files { .. }
                | typerule_sema::manifest::ConnectionKind::Database { .. } => {
                    if o.path.is_some() || o.body.is_none() {
                        self.error(
                            o.span,
                            format!("an event goes to a {} connection by a block that ends with {}: `outbound {} via {} as e:`", c.kind_name(), if c.pulls() == "files" { "`write(path, content)`" } else { "`insert(table, record)`" }, o.event, o.connection),
                        );
                    }
                }
                typerule_sema::manifest::ConnectionKind::Mail { .. } => {
                    self.error(o.span, format!("`{}` is a mailbox read over IMAP: emails are sent by an smtp connection", o.connection));
                }
                typerule_sema::manifest::ConnectionKind::Printer { .. } => {
                    if o.path.is_some() || o.body.is_none() {
                        self.error(
                            o.span,
                            format!("an event goes to a printer by a block that ends with `print(content)`: `outbound {} via {} as e:`", o.event, o.connection),
                        );
                    }
                }
                typerule_sema::manifest::ConnectionKind::Smtp { .. } => {
                    if o.path.is_some() {
                        self.error(
                            o.span,
                            "an email has no path: `outbound SendEmail via mail`",
                        );
                    }
                    // a block builds the email itself
                    if o.body.is_some() {
                        continue;
                    }
                    let text = |t: &Ty| matches!(t, Ty::Path { segments, .. } if segments.len() == 1 && ["Text", "Email"].contains(&segments[0].as_str()));
                    for need in ["to", "subject", "body"] {
                        match ev.fields.iter().find(|(n, _)| n == need) {
                            None => self.error(o.span, format!("an email event has `to`, `subject` and `body`: `{}` has no `{need}`", ev.name)),
                            Some((_, t)) if !text(t) => self.error(o.span, format!("`{}.{need}` is text (Text or Email) to go in an email", ev.name)),
                            _ => {}
                        }
                    }
                }
            }
        }
    }

    fn field_access(&mut self, base: &Expr, name: &str, optional: bool, span: Span) -> T {
        if let ExprKind::Name(b) = &base.kind {
            if b == "env" && self.is_env(b) {
                return self.env_var(name, span);
            }
        }
        let bt = self.infer(base);
        let bpath = self
            .path(base)
            .or_else(|| Some(vec![format!("#{}", u32::from(base.span.range.start()))]));
        let (inner, was_opt) = match &bt {
            T::Opt(i) => ((**i).clone(), true),
            other => (other.clone(), false),
        };
        if was_opt && !optional && self.in_fstring == 0 {
            let narrowed = bpath.as_ref().is_some_and(|p| self.is_some_at(p));
            if !narrowed {
                self.error(
                    span,
                    format!(
                        "`{}` is optional: use `?.` (or check it is not none first)",
                        print::expr(base)
                    ),
                );
            }
        }
        // a value that is not at a path: its units are rebased on a name of its own
        if let Some(p) = bpath
            .as_ref()
            .filter(|p| p.len() == 1 && p[0].starts_with('#'))
        {
            self.pseudo.insert(p[0].clone(), inner.clone());
        }
        let known = inner.clone();
        let inner = inner.bare().clone();
        self.record_access(&inner, name, span);
        self.retention_access(&inner, name, span);
        let required = self.required_by_facts(&known, bpath.as_deref(), name);
        let t = self.member(&inner, bpath, name, span);
        // what the value carries of the field
        let t = known.field_known(name, t);
        let t = if required && !optional {
            t.unopt().clone()
        } else {
            t
        };
        if optional && !matches!(t, T::Opt(_)) && was_opt {
            T::opt(t)
        } else {
            t
        }
    }

    /// A field `required when <condition>` whose condition the tests around prove: after
    /// `o.state is Shipped`, `o.shipped_at` (`required when state in {Shipped, Completed}`)
    /// is there.
    fn required_by_facts(&self, base: &T, bpath: Option<&[String]>, name: &str) -> bool {
        let (T::Ent(en), Some(bp)) = (base.bare(), bpath) else {
            return false;
        };
        let Some(f) = self.m.entity(en).and_then(|e| self.m.find_field(e, name)) else {
            return false;
        };
        let Some(cond) = &f.required_when else {
            return false;
        };
        // the values a field of the record may have here
        let value_of = |field: &str| -> Option<Vec<String>> {
            let mut p = bp.to_vec();
            p.push(field.to_string());
            let mut vs = self.values_at(&p)?;
            for (rel, r) in base.known() {
                if rel.len() == 1 && rel[0] == field {
                    vs = T::Enum {
                        name: String::new(),
                        variants: vs,
                    }
                    .refine(r)
                    .enum_variants()?;
                }
            }
            Some(vs)
        };
        fn holds(e: &Expr, value_of: &dyn Fn(&str) -> Option<Vec<String>>) -> bool {
            let field = |x: &Expr| match &x.kind {
                ExprKind::Name(n) => Some(n.clone()),
                ExprKind::Field { base, name, .. } if matches!(base.kind, ExprKind::SelfRef) => {
                    Some(name.clone())
                }
                _ => None,
            };
            let variants = |x: &Expr| -> Vec<String> {
                match &x.kind {
                    ExprKind::Name(n) => vec![n.clone()],
                    ExprKind::Set(items) => items
                        .iter()
                        .filter_map(|i| match &i.kind {
                            ExprKind::Name(n) => Some(n.clone()),
                            _ => None,
                        })
                        .collect(),
                    _ => Vec::new(),
                }
            };
            match &e.kind {
                ExprKind::Binary { op, lhs, rhs } => match op {
                    BinOp::And => holds(lhs, value_of) && holds(rhs, value_of),
                    BinOp::Or => holds(lhs, value_of) || holds(rhs, value_of),
                    // every value it may have passes the test
                    BinOp::Is | BinOp::Eq | BinOp::In => {
                        field(lhs).and_then(|f| value_of(&f)).is_some_and(|vs| {
                            let ok = variants(rhs);
                            !vs.is_empty() && vs.iter().all(|v| ok.contains(v))
                        })
                    }
                    BinOp::IsNot | BinOp::Ne | BinOp::NotIn => {
                        field(lhs).and_then(|f| value_of(&f)).is_some_and(|vs| {
                            let no = variants(rhs);
                            !no.is_empty() && !vs.is_empty() && vs.iter().all(|v| !no.contains(v))
                        })
                    }
                    _ => false,
                },
                _ => false,
            }
        }
        holds(cond, &value_of)
    }

    fn member(&mut self, base: &T, bpath: Option<Vec<String>>, name: &str, span: Span) -> T {
        match base {
            T::Ent(en) => {
                if let Some(e) = self.m.entity(en) {
                    if self.m.find_field(e, name).is_some() {
                        let en = en.clone();
                        return self.member_type(&en, name, bpath, None, span);
                    }
                    if e.is_ledger && (name == "source" || name == "date") {
                        return if name == "date" {
                            T::DateTime
                        } else {
                            T::Unknown
                        };
                    }
                    match name {
                        "id" => return T::Num(Num::Int),
                        "created_at" | "updated_at" => return T::DateTime,
                        "created_by" | "updated_by" => return T::Ent("User".into()),
                        "version" => return T::Num(Num::Int),
                        "warnings" => return T::list(T::Unknown),
                        "history" => {
                            self.error(span, "`history` is not available in expressions: read it through the API (`GET /v1/records/{entity}/{id}/history`)");
                            return T::Unknown;
                        }
                        _ => {}
                    }
                    if e.actions.iter().any(|a| a.name == name)
                        || e.methods.iter().any(|f| f.name == name)
                        || self.is_flow_action(e, name)
                    {
                        return T::Unknown;
                    }
                    // implementors may add members to a trait value
                    if e.kind == EntityKind::Trait {
                        return T::Unknown;
                    }
                    let en = en.clone();
                    self.error(span, format!("`{en}` has no field `{name}`"));
                }
                T::Unknown
            }
            T::Money { .. } | T::Price { .. } | T::Qty { .. } | T::Num(_) | T::Zero
                if name == "raw" =>
            {
                T::Num(Num::Decimal)
            }
            T::Money { cur, .. } if name == "currency" => match cur {
                Unit::Path(p) => {
                    let _ = p;
                    T::Ent("Currency".into())
                }
                _ => T::Ent("Currency".into()),
            },
            T::Text(_) if name == "is_provisional" => T::Bool,
            T::Date | T::DateTime if name == "month" => T::YearMonth,
            T::Date | T::DateTime if name == "year" => T::Num(Num::Int),
            T::Date | T::DateTime if matches!(name, "weekday" | "day" | "month_number") => {
                T::Num(Num::Int)
            }
            T::DateTime if name == "hour" || name == "minute" => T::Num(Num::Int),
            T::DateTime if name == "date" => T::Date,
            T::Current => match name {
                "user" => T::Ent("User".into()),
                "company" => T::Ent("Company".into()),
                // the AI agent acting for the user, by name; none for a person
                "agent" => T::opt(T::text()),
                _ => {
                    self.error(
                        span,
                        format!("`current` has no `{name}` (use current.user, current.company or current.agent)"),
                    );
                    T::Unknown
                }
            },
            T::Tuple(items) => {
                if let Some((_, t)) = items.iter().find(|(n, _)| n.as_deref() == Some(name)) {
                    return t.clone();
                }
                if items.iter().all(|(n, _)| n.is_some()) {
                    self.error(span, format!("this tuple has no field `{name}`"));
                }
                T::Unknown
            }
            T::Coll { .. } if name == "key" => self.group_key.clone().unwrap_or(T::Unknown),
            _ => T::Unknown,
        }
    }

    fn is_flow_action(&self, e: &Entity, name: &str) -> bool {
        e.flows
            .iter()
            .any(|f| f.transitions.iter().any(|t| t.by.as_deref() == Some(name)))
    }

    // ---- operators --------------------------------------------------------------------

    fn binary(&mut self, op: BinOp, lhs: &Expr, rhs: &Expr, span: Span) -> T {
        let lt = self.infer(lhs);
        let n = self.narrowed.len();
        match op {
            BinOp::And | BinOp::Implies => {
                let f = self.facts_true(lhs);
                self.narrowed.extend(f);
            }
            BinOp::Or => {
                let f = self.facts_false(lhs);
                self.narrowed.extend(f);
            }
            _ => {}
        }
        let rt = self.infer(rhs);
        self.narrowed.truncate(n);
        if matches!(
            op,
            BinOp::Eq | BinOp::Ne | BinOp::Is | BinOp::IsNot | BinOp::In | BinOp::NotIn
        ) {
            self.ruled_out(lhs, &lt, rhs, &rt, op);
        }
        match op {
            BinOp::Coalesce => {
                let t = self.unify_at(lt.unopt().clone(), rt, span);
                self.typed_zero_at(rhs, &t);
                // a value that is never none: the default is never taken
                if matches!(lt, T::Opt(_) | T::None | T::Unknown) || t.is_unknown() {
                    t
                } else {
                    lt
                }
            }
            BinOp::And | BinOp::Or | BinOp::Implies => {
                let what = match op {
                    BinOp::And => "`and`",
                    BinOp::Or => "`or`",
                    _ => "`implies`",
                };
                self.condition(&lt, lhs.span, what);
                self.condition(&rt, rhs.span, what);
                T::Bool
            }
            BinOp::In | BinOp::NotIn => {
                // `uom in [g, pcs]`: each name a value of the enum
                if let T::Enum { name, .. } = lt.unopt() {
                    let all = self.enum_values(name);
                    let items: Vec<&Expr> = match &rhs.kind {
                        ExprKind::List(items) => items.iter().map(|a| &a.value).collect(),
                        ExprKind::Set(items) => items.iter().collect(),
                        _ => Vec::new(),
                    };
                    for x in items {
                        let ExprKind::Name(v) = &x.kind else { continue };
                        let named = self.local(v).is_none()
                            && !self
                                .entity
                                .is_some_and(|en| self.m.find_field(en, v).is_some())
                            && (self.m.variant(v).is_some() || self.units.contains_key(v));
                        if named && !all.contains(v) {
                            self.error(x.span, format!("`{v}` is not a value of {name}"));
                        }
                    }
                }
                T::Bool
            }
            BinOp::Is | BinOp::IsNot => {
                if let (T::Enum { name, variants }, T::Variant(v)) = (lt.unopt(), &rt) {
                    if !variants.contains(v) && !self.enum_values(name).contains(v) {
                        self.error(rhs.span, format!("`{v}` is not a value of {name}"));
                    }
                }
                T::Bool
            }
            BinOp::Range => T::list(lt),
            _ => self.binary_types(op, lt, rt, span),
        }
    }

    /// A `0` written where an amount, a quantity or a price is (`x ?? 0`, `a if c else 0`,
    /// an arm of `when:` or `match`): the engine makes it the zero of that type, not a number.
    fn typed_zero_at(&mut self, e: &Expr, t: &T) {
        let zero = matches!(&e.kind, ExprKind::Lit(Lit::Number(n)) if n == "0");
        if zero && matches!(t.unopt(), T::Money { .. } | T::Qty { .. } | T::Price { .. }) {
            self.sum_types.insert(e.span, t.unopt().clone());
        }
    }

    /// A test of an enum against a value the tests around have already ruled out: inside
    /// `where(i => i.uom in [g, kg])`, `i.uom == l` is always false.
    fn ruled_out(&mut self, lhs: &Expr, lt: &T, rhs: &Expr, rt: &T, op: BinOp) {
        let T::Enum { name, variants } = lt.unopt() else {
            return;
        };
        let tested = match rt {
            T::Variant(v) => vec![v.clone()],
            _ if matches!(op, BinOp::In | BinOp::NotIn) => {
                self.variant_names(rhs, true).unwrap_or_default()
            }
            _ => return,
        };
        let all = self.enum_values(name);
        let gone: Vec<String> = tested
            .into_iter()
            .filter(|v| all.contains(v) && !variants.contains(v))
            .collect();
        if gone.is_empty() {
            return;
        }
        let x = print::expr(lhs);
        self.error(
            rhs.span,
            format!(
                "`{x}` cannot be {} here: it is {}",
                one_of(&gone),
                one_of(variants)
            ),
        );
    }

    fn same_unit(&self, a: &Unit, b: &Unit, money: bool) -> bool {
        match (a, b) {
            (Unit::Const(x), Unit::Const(y)) => {
                if money {
                    x == y
                } else {
                    x == y || self.units.contains_key(x) && self.units.get(x) == self.units.get(y)
                }
            }
            // currencies never convert by themselves: one read from the data may be another
            _ if money => !currencies_may_differ(a, b),
            // the same unit, whichever it is
            _ if a == b && !matches!(a, Unit::OneOf(_)) => true,
            // units read from the data convert at run time when they are of the same kind: the
            // kinds they may be of are known when they are values of an enum of units
            _ => match (self.unit_kinds(a), self.unit_kinds(b)) {
                (Some(ka), Some(kb)) => {
                    let first = &ka[0].1;
                    ka.iter().chain(&kb).all(|(_, k)| k == first)
                }
                _ => true,
            },
        }
    }

    /// Whether one of two units is on a scale that does not start at zero (`degC`): `10 degC +
    /// 50 degF` has no meaning until one is converted.
    fn on_another_scale(&self, a: &Unit, b: &Unit) -> bool {
        [a, b].iter().any(|u| {
            self.unit_kinds(u)
                .is_some_and(|ks| ks.iter().any(|(c, _)| self.offsets.contains(c)))
        })
    }

    /// The units a unit may be, each with its kind (weight, volume, …): the unit itself when it
    /// is fixed, the values of the enum a unit path ends on (`ingredient.uom`, with
    /// `uom: enum(g, kg, l, ml)`); `None` when the data decides (a reference to a `Uom`).
    fn unit_kinds(&self, u: &Unit) -> Option<Vec<(String, String)>> {
        let kind = |c: &str| self.units.get(c).map(|k| (c.to_string(), k.clone()));
        match u {
            Unit::Const(c) => kind(c).map(|k| vec![k]),
            Unit::OneOf(us) => us.iter().map(|c| kind(c)).collect(),
            // the values the enum may have here, after the tests around
            Unit::Path(p) => self
                .values_at(p)
                .filter(|vs| !vs.is_empty())?
                .iter()
                .map(|v| kind(v))
                .collect(),
            Unit::Unknown => None,
        }
    }

    /// Why two units may not go together: the kinds a unit read from an enum may be of
    /// (`: ingredient.uom may be g, kg (weight) or l, ml (volume)`); empty when it is not that.
    fn kinds_note(&self, a: &Unit, b: &Unit) -> String {
        let mut out = String::new();
        for u in [a, b] {
            let Some(ks) = self.unit_kinds(u).filter(|_| matches!(u, Unit::Path(_))) else {
                continue;
            };
            let mut groups: Vec<(String, Vec<String>)> = Vec::new();
            for (c, k) in ks {
                match groups.iter_mut().find(|(g, _)| *g == k) {
                    Some((_, cs)) => cs.push(c),
                    None => groups.push((k, vec![c])),
                }
            }
            let kinds: Vec<String> = groups
                .iter()
                .map(|(k, cs)| format!("{} ({})", cs.join(", "), k.to_lowercase()))
                .collect();
            out.push_str(&format!(
                "{} `{}` may be {}",
                if out.is_empty() { ":" } else { ";" },
                u.show(),
                kinds.join(" or ")
            ));
        }
        out
    }

    /// The error for two amounts whose currencies may differ.
    fn currency_error(&mut self, span: Span, verb: &str, l: &T, r: &T, a: &Unit, b: &Unit) {
        let and = if verb == "divide" { "by" } else { "and" };
        if matches!((a, b), (Unit::Const(_), Unit::Const(_))) {
            self.error(span, format!("cannot {verb} {l} {and} {r}"));
        } else {
            self.error(
                span,
                format!("cannot {verb} {l} {and} {r}: they may be in different currencies (convert one with `convert(…, to=…)`)"),
            );
        }
    }

    fn binary_types(&mut self, op: BinOp, lt: T, rt: T, span: Span) -> T {
        use BinOp::*;
        // arithmetic and ordering need both values: a missing one is not zero
        if matches!(op, Add | Sub | Mul | Div | Lt | Le | Gt | Ge) && self.in_fstring == 0 {
            // `x + none`, `x > none`: nothing to compute with (`== none` asks whether it is)
            if matches!(lt, T::None) || matches!(rt, T::None) {
                let verb = match op {
                    Add => "add",
                    Sub => "subtract",
                    Mul => "multiply",
                    Div => "divide",
                    _ => "compare",
                };
                self.error(
                    span,
                    format!("cannot {verb} {lt} and {rt}: none is no value (to ask whether a value is missing, write `x == none`)"),
                );
                return T::Unknown;
            }
            for t in [&lt, &rt] {
                if matches!(t, T::Opt(_)) {
                    self.error(
                        span,
                        format!("{t} may be none: give a default with `??`, or check it is not none first"),
                    );
                    return T::Unknown;
                }
            }
        }
        let (l, r) = (lt.unopt().clone(), rt.unopt().clone());
        let verb = match op {
            Add => "add",
            Sub => "subtract",
            _ => "compare",
        };
        match op {
            Add | Sub | Eq | Ne | Lt | Le | Gt | Ge => {
                let cmp = !matches!(op, Add | Sub);
                let out = match (&l, &r) {
                    (T::Money { cur: a, exact: ea }, T::Money { cur: b, exact: eb }) => {
                        if !self.same_unit(a, b, true) {
                            let (a, b) = (a.clone(), b.clone());
                            self.currency_error(span, verb, &l, &r, &a, &b);
                        }
                        T::Money {
                            cur: a.clone(),
                            exact: *ea || *eb,
                        }
                    }
                    (T::Qty { unit: a, exact: ea }, T::Qty { unit: b, exact: eb }) => {
                        if !self.same_unit(a, b, false) {
                            let note = self.kinds_note(a, b);
                            self.error(span, format!("cannot {verb} {l} and {r}{note}"));
                        } else if !cmp && a != b && self.on_another_scale(a, b) {
                            self.error(span, format!("cannot {verb} {l} and {r}: temperatures on different scales; convert one with .to() first"));
                        }
                        T::Qty {
                            unit: a.clone(),
                            exact: *ea || *eb,
                        }
                    }
                    (
                        T::Price {
                            cur: a, per: pa, ..
                        },
                        T::Price {
                            cur: b, per: pb, ..
                        },
                    ) => {
                        if !self.same_unit(a, b, true) {
                            let (a, b) = (a.clone(), b.clone());
                            self.currency_error(span, verb, &l, &r, &a, &b);
                        } else if !self.same_unit(pa, pb, false) {
                            let note = self.kinds_note(pa, pb);
                            self.error(span, format!("cannot {verb} {l} and {r}{note}"));
                        }
                        l.clone()
                    }
                    // durations: with durations, and with 0 (`hours > 0`); a bare number has no unit
                    (T::Duration, T::Duration)
                    | (T::Duration, T::Zero)
                    | (T::Zero, T::Duration) => T::Duration,
                    (T::Duration, T::Num(_)) | (T::Num(_), T::Duration) => {
                        self.error(span, format!("cannot {verb} {l} and {r}: write the unit, as in `5 hours`, `30 minutes`, `2 days`"));
                        T::Unknown
                    }
                    (T::Money { .. } | T::Qty { .. } | T::Price { .. }, T::Zero) => l.clone(),
                    (T::Zero, T::Money { .. } | T::Qty { .. } | T::Price { .. }) => r.clone(),
                    (T::Date, T::Duration) | (T::DateTime, T::Duration) if !cmp => l.clone(),
                    (T::Date, T::Date) | (T::DateTime, T::DateTime) if op == Sub => T::Duration,
                    (T::Num(a), T::Num(b)) => T::Num(if *a == Num::Int && *b == Num::Int {
                        Num::Int
                    } else if *a == Num::Percent && *b == Num::Percent {
                        Num::Percent
                    } else {
                        Num::Decimal
                    }),
                    (T::Num(n), T::Zero) | (T::Zero, T::Num(n)) => T::Num(if *n == Num::Percent {
                        Num::Decimal
                    } else {
                        n.clone()
                    }),
                    (T::Zero, T::Zero) => T::Zero,
                    (T::Coll { .. }, T::Coll { .. } | T::Unknown) if op == Add => l.clone(),
                    (T::Text(_), T::Text(_)) if op != Sub => T::text(),
                    // different kinds of measure, or a measure and a plain number
                    (
                        T::Money { .. } | T::Qty { .. } | T::Price { .. },
                        T::Money { .. } | T::Qty { .. } | T::Price { .. } | T::Num(_),
                    )
                    | (T::Num(_), T::Money { .. } | T::Qty { .. } | T::Price { .. }) => {
                        self.error(span, format!("cannot {verb} {l} and {r}"));
                        T::Unknown
                    }
                    (T::Enum { name, variants }, T::Variant(v))
                    | (T::Variant(v), T::Enum { name, variants })
                        if matches!(op, Eq | Ne) =>
                    {
                        if !variants.contains(v) && !self.enum_values(name).contains(v) {
                            self.error(span, format!("`{v}` is not a value of {name}"));
                        }
                        T::Bool
                    }
                    // two maps (or the pairs written for one): `+` the keys of both
                    (T::Map(_), x) | (x, T::Map(_))
                        if matches!(op, Add | Eq | Ne) && maps::map_like(x) =>
                    {
                        if matches!(l, T::Map(_)) {
                            l.clone()
                        } else {
                            r.clone()
                        }
                    }
                    (T::Json, T::Json) if matches!(op, Eq | Ne) => T::Bool,
                    (a, b) if matches!(op, Lt | Le | Gt | Ge) && orderable(a, b) => T::Bool,
                    (T::Ent(a), T::Ent(b)) if matches!(op, Eq | Ne) => {
                        if a != b && !self.compatible_entities(a, b) {
                            self.error(span, format!("cannot {verb} {l} and {r}"));
                        }
                        T::Bool
                    }
                    (T::Enum { name: a, .. }, T::Enum { name: b, .. }) if matches!(op, Eq | Ne) => {
                        if a != b {
                            self.error(span, format!("cannot {verb} {l} and {r}"));
                        }
                        T::Bool
                    }
                    // an instant and a day: the day of the instant in the project's zone
                    (T::Date, T::DateTime) | (T::DateTime, T::Date) if matches!(op, Eq | Ne) => {
                        T::Bool
                    }
                    // the same kind of value is compared with `==`; two kinds never are
                    (a, b) => {
                        let same = matches!((operand_kind(a), operand_kind(b)), (Some(x), Some(y)) if x == y);
                        let known = operand_kind(a).is_some() && operand_kind(b).is_some();
                        let equality = matches!(op, Eq | Ne);
                        if known && !(equality && same) {
                            self.error(span, format!("cannot {verb} {l} and {r}"));
                        }
                        T::Unknown
                    }
                };
                if cmp {
                    T::Bool
                } else {
                    out
                }
            }
            Mul => match (&l, &r) {
                (T::Qty { unit, .. }, T::Price { cur, per, .. })
                | (T::Price { cur, per, .. }, T::Qty { unit, .. }) => {
                    if !self.same_unit(unit, per, false) {
                        let (a, b) = if matches!(l, T::Qty { .. }) {
                            (&l, &r)
                        } else {
                            (&r, &l)
                        };
                        let note = self.kinds_note(unit, per);
                        self.error(span, format!("cannot multiply {a} by {b}{note}"));
                    }
                    T::Money {
                        cur: cur.clone(),
                        exact: true,
                    }
                }
                // a product by an integer needs no rounding: it keeps the operand's exactness
                (T::Money { cur, exact }, T::Num(Num::Int))
                | (T::Num(Num::Int), T::Money { cur, exact }) => T::Money {
                    cur: cur.clone(),
                    exact: *exact,
                },
                (T::Money { cur, .. }, n) | (n, T::Money { cur, .. }) if n.is_numeric() => {
                    T::Money {
                        cur: cur.clone(),
                        exact: true,
                    }
                }
                (T::Price { cur, per, exact }, T::Num(Num::Int))
                | (T::Num(Num::Int), T::Price { cur, per, exact }) => T::Price {
                    cur: cur.clone(),
                    per: per.clone(),
                    exact: *exact,
                },
                (T::Price { cur, per, .. }, n) | (n, T::Price { cur, per, .. })
                    if n.is_numeric() =>
                {
                    T::Price {
                        cur: cur.clone(),
                        per: per.clone(),
                        exact: true,
                    }
                }
                (T::Qty { unit, exact }, T::Num(Num::Int))
                | (T::Num(Num::Int), T::Qty { unit, exact }) => T::Qty {
                    unit: unit.clone(),
                    exact: *exact,
                },
                (T::Qty { unit, .. }, n) | (n, T::Qty { unit, .. }) if n.is_numeric() => T::Qty {
                    unit: unit.clone(),
                    exact: true,
                },
                // a percentage of a percentage is a percentage (22% × 50% = 11%)
                (T::Num(a), T::Num(b)) => T::Num(if *a == Num::Int && *b == Num::Int {
                    Num::Int
                } else if *a == Num::Percent && *b == Num::Percent {
                    Num::Percent
                } else {
                    Num::Decimal
                }),
                (T::Num(n), T::Zero) | (T::Zero, T::Num(n)) => T::Num(if *n == Num::Percent {
                    Num::Decimal
                } else {
                    n.clone()
                }),
                (T::Duration, n) if n.is_numeric() => T::Duration,
                (T::Money { .. }, T::Money { .. })
                | (T::Money { .. }, T::Qty { .. })
                | (T::Qty { .. }, T::Money { .. }) => {
                    self.error(span, format!("cannot multiply {l} by {r}"));
                    T::Unknown
                }
                (T::Num(_) | T::Zero, T::Duration) => T::Duration,
                (a, b) => {
                    if operand_kind(a).is_some() && operand_kind(b).is_some() {
                        self.error(span, format!("cannot multiply {l} by {r}"));
                    }
                    T::Unknown
                }
            },
            Div => match (&l, &r) {
                // a ratio: of the same currency, of units of the same kind
                (T::Money { cur: a, .. }, T::Money { cur: b, .. })
                | (T::Price { cur: a, .. }, T::Price { cur: b, .. }) => {
                    if !self.same_unit(a, b, true) {
                        let (a, b) = (a.clone(), b.clone());
                        self.currency_error(span, "divide", &l, &r, &a, &b);
                        let _ = (a, b);
                    }
                    T::Num(Num::Decimal)
                }
                (T::Qty { unit: a, .. }, T::Qty { unit: b, .. }) => {
                    if !self.same_unit(a, b, false) {
                        let note = self.kinds_note(a, b);
                        self.error(span, format!("cannot divide {l} by {r}{note}"));
                    }
                    T::Num(Num::Decimal)
                }
                (T::Duration, T::Duration) => T::Num(Num::Decimal),
                (T::Duration, n) if n.is_numeric() => T::Duration,
                (T::Money { cur, .. }, T::Qty { unit, .. }) => T::Price {
                    cur: cur.clone(),
                    per: unit.clone(),
                    exact: true,
                },
                (T::Money { cur, .. }, n) if n.is_numeric() => T::Money {
                    cur: cur.clone(),
                    exact: true,
                },
                (T::Price { cur, per, .. }, n) if n.is_numeric() => T::Price {
                    cur: cur.clone(),
                    per: per.clone(),
                    exact: true,
                },
                (T::Qty { unit, .. }, n) if n.is_numeric() => T::Qty {
                    unit: unit.clone(),
                    exact: true,
                },
                (T::Num(_) | T::Zero, T::Num(_) | T::Zero) => T::Num(Num::Decimal),
                (a, b) => {
                    if operand_kind(a).is_some() && operand_kind(b).is_some() {
                        self.error(span, format!("cannot divide {l} by {r}"));
                    }
                    T::Unknown
                }
            },
            _ => T::Unknown,
        }
    }

    // ---- match ------------------------------------------------------------------------

    /// `a if cond else b`: each branch where the test holds, or fails. Kept out of
    /// `infer_raw`, whose frame every nested expression pays for.
    #[inline(never)]
    fn if_expr(&mut self, cond: &Expr, then: &Expr, otherwise: &Expr, span: Span) -> T {
        let discarded = std::mem::take(&mut self.discard_next);
        let ct = self.infer(cond);
        self.condition(&ct, cond.span, "`if`");
        let n = self.narrowed.len();
        let ft = self.facts_true(cond);
        self.narrowed.extend(ft);
        let a = self.infer(then);
        let a = self.settle(a);
        self.narrowed.truncate(n);
        let ff = self.facts_false(cond);
        self.narrowed.extend(ff);
        let b = self.infer(otherwise);
        let b = self.settle(b);
        self.narrowed.truncate(n);
        let t = if discarded {
            unify(a, b)
        } else {
            self.unify_at(a, b, span)
        };
        self.typed_zero_at(then, &t);
        self.typed_zero_at(otherwise, &t);
        t
    }

    /// `when:`: each arm where its condition holds and those before it failed.
    #[inline(never)]
    fn when_expr(&mut self, arms: &[(Option<Expr>, Expr)]) -> T {
        let discarded = std::mem::take(&mut self.discard_next);
        let mut out = T::Unknown;
        let n = self.narrowed.len();
        for (c, v) in arms {
            let m = self.narrowed.len();
            if let Some(c) = c {
                self.infer(c);
                let f = self.facts_true(c);
                self.narrowed.extend(f);
            }
            let t = self.infer(v);
            let t = self.settle(t);
            // the next branches run when this condition failed
            self.narrowed.truncate(m);
            if let Some(c) = c {
                let f = self.facts_false(c);
                self.narrowed.extend(f);
            }
            out = if discarded {
                unify(out, t)
            } else {
                self.unify_at(out, t, v.span)
            };
        }
        self.narrowed.truncate(n);
        for (_, v) in arms {
            self.typed_zero_at(v, &out);
        }
        out
    }

    fn match_expr(&mut self, subject: &Expr, arms: &[Arm], span: Span) -> T {
        let discarded = std::mem::take(&mut self.discard_next);
        let st = self.infer(subject);
        let sp = self.path(subject);
        // the values the subject may have here, and all those of its enum
        let (here, all) = match st.unopt() {
            T::Enum { name, variants } => (variants.clone(), self.enum_values(name)),
            _ => (Vec::new(), Vec::new()),
        };
        let mut covered: HashSet<String> = HashSet::new();
        let mut catch_all = false;
        let mut has_none = false;
        let mut out = T::Unknown;
        for arm in arms {
            self.push();
            // the values of the subject this arm takes, and the entity it is a record of
            let mut takes: Vec<String> = Vec::new();
            let mut is: Option<String> = None;
            let mut rest = false;
            let before: Vec<String> = covered.iter().cloned().collect();
            for p in &arm.patterns {
                match p {
                    Pattern::Wildcard => {
                        catch_all = true;
                        rest = true;
                    }
                    Pattern::Lit(Lit::None) => has_none = true,
                    Pattern::Lit(_) => rest = true,
                    // a value of the subject's enum, lower case too (`g`, `kg`): otherwise a name
                    // that takes the value
                    Pattern::Name(n)
                        if n.chars().next().is_some_and(char::is_uppercase)
                            || !all.is_empty() && self.m.variant(n).is_some() =>
                    {
                        if all.contains(n) && !here.contains(n) {
                            let what = sp
                                .as_ref()
                                .map(|_| format!("`{}`", print::expr(subject)))
                                .unwrap_or_else(|| "the value".into());
                            self.error(
                                arm.body.span,
                                format!(
                                    "this arm never runs: {what} cannot be {n} here (it is {})",
                                    one_of(&here)
                                ),
                            );
                        } else if !all.is_empty() && !all.contains(n) && self.m.variant(n).is_some()
                        {
                            self.error(
                                arm.body.span,
                                format!("`{n}` is not a value of {}", st.unopt()),
                            );
                        }
                        covered.insert(n.clone());
                        takes.push(n.clone());
                    }
                    Pattern::Name(n) => {
                        catch_all = true;
                        rest = true;
                        let rest_t = st.unopt().clone().refine(&Refine::NotIn(before.clone()));
                        self.bind(n, rest_t);
                    }
                    Pattern::Ctor { name, args } => {
                        covered.insert(name.clone());
                        if self.m.entity(name).is_some() {
                            is = Some(name.clone());
                        }
                        self.bind_ctor(name, args, &st);
                    }
                }
            }
            // in the arm, the subject is what the arm takes
            let n = self.narrowed.len();
            if let Some(p) = &sp {
                if rest {
                    if !before.is_empty() {
                        self.narrowed.push((p.clone(), Refine::NotIn(before)));
                    }
                } else if !takes.is_empty() {
                    self.narrowed.push((p.clone(), Refine::In(takes)));
                } else if let Some(e) = is {
                    self.narrowed.push((p.clone(), Refine::Is(e)));
                }
            }
            let t = self.infer(&arm.body);
            let t = self.settle(t);
            self.narrowed.truncate(n);
            self.pop();
            out = if discarded {
                unify(out, t)
            } else {
                self.unify_at(out, t, arm.body.span)
            };
        }
        for arm in arms {
            self.typed_zero_at(&arm.body, &out);
        }
        if !catch_all {
            let mut missing: Vec<String> = Vec::new();
            if let T::Enum { variants, .. } = st.unopt() {
                missing.extend(variants.iter().filter(|v| !covered.contains(*v)).cloned());
            }
            if matches!(st, T::Opt(_)) && !has_none && matches!(st.unopt(), T::Enum { .. }) {
                missing.push("none".into());
            }
            if !missing.is_empty() {
                self.error(
                    span,
                    format!("non-exhaustive match: missing {}", missing.join(", ")),
                );
            }
        }
        out
    }

    fn bind_ctor(&mut self, name: &str, args: &[Pattern], subject: &T) {
        if name == "some" {
            if let Some(Pattern::Name(b)) = args.first() {
                self.bind(b, subject.unopt().clone());
            }
            return;
        }
        if self.m.entity(name).is_some() {
            if let Some(Pattern::Name(b)) = args.first() {
                self.bind(b, T::Ent(name.into()));
            }
            return;
        }
        if let Some(v) = self.m.variant(name) {
            let fields = v.fields.clone();
            for (i, a) in args.iter().enumerate() {
                if let Pattern::Name(b) = a {
                    let t = fields
                        .get(i)
                        .map(|(_, t)| self.decl_ty(t, &["self".into()]))
                        .unwrap_or(T::Unknown);
                    self.bind(b, t);
                }
            }
        }
    }

    // ---- calls ------------------------------------------------------------------------

    fn kwarg<'a>(args: &'a [Arg], name: &str) -> Option<&'a Expr> {
        args.iter()
            .find(|a| a.name.as_deref() == Some(name))
            .map(|a| &a.value)
    }

    fn call(&mut self, callee: &Expr, args: &[Arg], span: Span) -> T {
        match &callee.kind {
            ExprKind::Name(n) => self.call_name(n, args, span),
            ExprKind::Field {
                base,
                name,
                optional,
            } => {
                let bt = self.infer(base);
                let bpath = self.path(base);
                if matches!(bt, T::Opt(_)) && !optional && self.in_fstring == 0 {
                    let narrowed = bpath.as_ref().is_some_and(|p| self.is_some_at(p));
                    if !narrowed {
                        self.error(
                            span,
                            format!(
                                "`{}` is optional: use `?.` (or check it is not none first)",
                                print::expr(base)
                            ),
                        );
                    }
                }
                let inner = bt.unopt().clone();
                // records `from` a format: `ShopOrder.parse(text)` and `order.json()`, `x.xml()`;
                // `PosRow.parse_rows(text)` and `rows.csv()`, `rows.fixed()` for files of rows
                let format_of = |m: &'m Model, r: &str| -> Option<&'m str> {
                    m.entity(r).and_then(|e| e.format.as_deref())
                };
                let by_rows = |f: &str| matches!(f, "csv" | "fixed");
                match (&inner, name.as_str()) {
                    // the answer of a delivery: `d.header("Location")`, none when not sent
                    (T::Tuple(fs), "header")
                        if fs.iter().any(|(n, _)| n.as_deref() == Some("headers")) =>
                    {
                        let ts: Vec<T> = args.iter().map(|a| self.infer(&a.value)).collect();
                        if ts.len() != 1
                            || args[0].name.is_some()
                            || !matches!(ts[0].unopt(), T::Text(_) | T::Unknown)
                        {
                            self.error(
                                span,
                                "`header` takes the name of a header: `d.header(\"Location\")`",
                            );
                        }
                        return T::Opt(Box::new(T::text()));
                    }
                    (T::Table(r), "parse" | "parse_rows") if format_of(self.m, r).is_some() => {
                        let r = r.clone();
                        let fmt = format_of(self.m, &r).unwrap_or_default();
                        let what = typerule_ir::formats::title(fmt);
                        if by_rows(fmt) && name == "parse" {
                            self.error(span, format!("{what} is read row by row: `{r}.parse_rows(text)`, a list of `{r}`"));
                        } else if !by_rows(fmt) && name == "parse_rows" {
                            self.error(span, format!("{what} is one document: `{r}.parse(text)`"));
                        }
                        match args {
                            [a] => {
                                let t = self.infer(&a.value);
                                if !matches!(t.unopt(), T::Text(_) | T::Unknown) {
                                    self.error(
                                        a.value.span,
                                        format!("`{r}.{name}` reads text: the document"),
                                    );
                                }
                            }
                            _ => self.error(
                                span,
                                format!(
                                    "`{r}.{name}` takes one argument, the text of the document"
                                ),
                            ),
                        }
                        return if by_rows(fmt) {
                            T::list(T::Ent(r))
                        } else {
                            T::Ent(r)
                        };
                    }
                    (T::Ent(r), "json" | "form" | "xml" | "csv" | "fixed")
                        if format_of(self.m, r).is_some() =>
                    {
                        let fmt = format_of(self.m, r).unwrap_or_default();
                        if by_rows(fmt) {
                            self.error(span, format!("`{r}` is a row of {}: the file is written from the list of its rows, `rows.{fmt}()`", typerule_ir::formats::title(fmt)));
                        } else if name != fmt {
                            self.error(
                                span,
                                format!(
                                    "`{r}` is a record `from {fmt}`: it is written with `{fmt}()`"
                                ),
                            );
                        }
                        if !args.is_empty() {
                            self.error(span, format!("`{name}()` takes no argument"));
                        }
                        return T::text();
                    }
                    (T::Coll { elem, .. }, "csv" | "fixed") => {
                        if let T::Ent(r) = elem.unopt() {
                            if let Some(fmt) = format_of(self.m, r) {
                                if fmt != name {
                                    self.error(span, format!("`{r}` is a record `from {fmt}`: `{name}()` writes the rows of a record `from {name}`"));
                                }
                                if !args.is_empty() {
                                    self.error(span, format!("`{name}()` takes no argument"));
                                }
                                // the header of an empty list: the runtime cannot see its type
                                self.row_records.insert(callee.span, r.clone());
                                return T::text();
                            }
                        }
                    }
                    _ => {}
                }
                let bpath = bpath
                    .or_else(|| Some(vec![format!("#{}", u32::from(base.span.range.start()))]));
                self.record_access(&inner, name, callee.span);
                let t = self.method(&inner, bpath, name, args, span);
                if *optional && matches!(bt, T::Opt(_)) {
                    T::opt(t)
                } else {
                    t
                }
            }
            _ => {
                self.infer(callee);
                self.args(args);
                T::Unknown
            }
        }
    }

    fn args(&mut self, args: &[Arg]) -> Vec<T> {
        args.iter().map(|a| self.infer(&a.value)).collect()
    }

    fn call_name(&mut self, n: &str, args: &[Arg], span: Span) -> T {
        // local function (fn defined inside a reaction)
        if let Some(f) = self.local(n).and_then(|l| l.func.clone()) {
            return self.call_fn_at(&f, args, span);
        }
        // sha256, vat_valid, random_code, add_business_days…: check/stdlib.rs
        if let Some(t) = self.std_call(n, args, span) {
            return t;
        }
        // `Int(x)`, `Decimal(x)`, `Text(x)`: check/maps.rs
        if let Some(t) = self.conversion(n, args, span) {
            return t;
        }
        match n {
            // a document of a `.trp` file, rendered
            "render" | "zpl" if !self.m.fns.iter().any(|f| f.name == n) => {
                return self.check_render(n, args, span);
            }
            "sign" | "p7m" | "xades" | "pgp_sign" | "pgp_encrypt"
                if !self.m.fns.iter().any(|f| f.name == n) =>
            {
                return self.check_sign(n, args, span);
            }
            // a header of the request an inbound or an endpoint handles: none when not sent
            "header"
                if (self.context.starts_with("inbound ")
                    || self.context.starts_with("endpoint "))
                    && !self.m.fns.iter().any(|f| f.name == n) =>
            {
                let ts: Vec<T> = args.iter().map(|a| self.infer(&a.value)).collect();
                let text = matches!(ts.first().map(|t| t.unopt()), Some(T::Text(_) | T::Unknown));
                if args.len() != 1 || args[0].name.is_some() || !text {
                    self.error(
                        span,
                        "`header` takes the name of a header: `header(\"X-Shopify-Webhook-Id\")`",
                    );
                }
                return T::Opt(Box::new(T::text()));
            }
            // the request of an `outbound … as e:` block (`check_outbounds`)
            // a file to a folder of an sftp or ftp connection: `write("out/a.csv", rows.csv())`;
            // a row to an exchange table of a database: `insert("EXCHANGE", ErpOrder(…))`
            "write" | "insert" if self.context.starts_with("outbound ") => {
                let mut ts = Vec::new();
                for a in args {
                    ts.push(self.infer(&a.value));
                }
                if args.len() != 2 || args.iter().any(|a| a.name.is_some()) {
                    self.error(
                        span,
                        format!(
                            "`{n}` takes two values: `{n}({}, …)`",
                            if n == "write" { "path" } else { "table" }
                        ),
                    );
                } else {
                    if !matches!(ts[0].unopt(), T::Text(_) | T::Unknown) {
                        self.error(
                            args[0].value.span,
                            format!(
                                "the {} is text",
                                if n == "write" { "path" } else { "table" }
                            ),
                        );
                    }
                    // a table named in the code: its name only, checked again where it runs
                    if let ExprKind::Lit(Lit::Str(t)) = &args[0].value.kind {
                        let name = |p: &str| {
                            !p.is_empty()
                                && p.chars()
                                    .all(|c| c.is_alphanumeric() || matches!(c, '_' | '$'))
                        };
                        if n == "insert" && !(t.split('.').count() <= 2 && t.split('.').all(name)) {
                            self.error(args[0].value.span, format!("`{t}`: a table, its name only (`EXCHANGE_ORDERS`, `erp.exchange_orders`)"));
                        }
                    }
                    let ok = match ts[1].unopt() {
                        T::Ent(r) if n == "insert" => self
                            .m
                            .entity(r)
                            .is_some_and(|e| e.format.as_deref() == Some("json")),
                        T::Ent(r) => self.m.entity(r).is_some_and(|e| e.format.is_some()),
                        T::Text(_) | T::Unknown => n == "write",
                        // a document rendered: its bytes
                        T::Tuple(_) => n == "write",
                        // the rows of a file, written in the encoding of their record
                        T::Coll {
                            elem, set: false, ..
                        } => {
                            n == "write"
                                && matches!(elem.unopt(), T::Ent(r) if self.m.entity(r).is_some_and(|e| matches!(e.format.as_deref(), Some("csv" | "fixed"))))
                        }
                        _ => false,
                    };
                    if !ok {
                        self.error(args[1].value.span, if n == "write" { "the content is text, a record with a format, or the rows of a file (a list of a record `from csv` or `from fixed`)" } else { "the row is a record `from json` (its fields, or their `at`, are the columns)" });
                    }
                }
                // a request sent: no value
                return T::None;
            }
            // what a printer connection prints: `print(zpl(ParcelLabel(p)))`,
            // `print(render(InvoicePdf(inv)))`, or raw text
            "print" if self.context.starts_with("outbound ") => {
                let ts: Vec<T> = args.iter().map(|a| self.infer(&a.value)).collect();
                if args.len() != 1 || args[0].name.is_some() {
                    self.error(
                        span,
                        "`print` takes one value: `print(zpl(ParcelLabel(p)))`, `print(render(InvoicePdf(inv)))`",
                    );
                } else {
                    let ok = match ts[0].unopt() {
                        T::Text(_) | T::Unknown => true,
                        // a document rendered (`render(…)`, `sign(…)`): its bytes
                        T::Tuple(f) => f.iter().any(|(k, _)| k.as_deref() == Some("hash")),
                        _ => false,
                    };
                    if !ok {
                        self.error(args[0].value.span, "what is printed is text (ZPL, or the raw text the printer takes: `zpl(ParcelLabel(p))`) or a document (`render(InvoicePdf(inv))`)");
                    }
                }
                return T::None;
            }
            // an email: its parts by name, text but for the documents attached
            "email" if self.context.starts_with("outbound ") => {
                for a in args {
                    let t = self.infer(&a.value);
                    match a.name.as_deref() {
                        Some("attachments") => {
                            let ok = match t.unopt() {
                                T::Coll { elem, .. } => matches!(&**elem, T::Tuple(_) | T::Unknown),
                                T::Unknown => true,
                                _ => false,
                            };
                            if !ok {
                                self.error(a.value.span, "`attachments` is a list of documents: `attachments=[render(InvoicePdf(inv))]`");
                            }
                        }
                        Some(k @ ("to" | "subject" | "body" | "html")) => {
                            if !matches!(t.unopt(), T::Text(_) | T::Unknown) {
                                let what = if matches!(k, "body" | "html") {
                                    ", what the email says (a record is sent with `post`, not by email)"
                                } else {
                                    ""
                                };
                                self.error(a.value.span, format!("`email(…)`: `{k}` is text{what}"));
                            }
                        }
                        _ => self.error(a.value.span, "`email` takes its parts by name: `to`, `subject`, `body`, `html` and `attachments` (`email(to=…, subject=…, body=…)`)"),
                    }
                }
                if !args.iter().any(|a| a.name.as_deref() == Some("to")) {
                    self.error(
                        span,
                        "an email says who it goes to: `email(to=…, subject=…, body=…)`",
                    );
                }
                return T::None;
            }
            "post" | "put" | "patch" | "delete" | "get" | "head" | "soap" | "graphql"
            | "upload"
                if self.context.starts_with("outbound ") =>
            {
                return self.check_request(n, args, span);
            }
            // what `publish` generates
            "__from" | "__changed" => {
                for a in args {
                    self.infer(&a.value);
                }
                return T::Bool;
            }
            // the smallest or the greatest of two values or more (of one collection: `xs.min()`)
            "min" | "max" if !self.m.fns.iter().any(|f| f.name == n) => {
                let ts: Vec<T> = args.iter().map(|a| self.infer(&a.value)).collect();
                if args.len() < 2 || args.iter().any(|a| a.name.is_some()) {
                    self.error(span, format!("`{n}` takes two values or more: `{n}(a, b)` (of a collection: `xs.{n}()`)"));
                    return T::Unknown;
                }
                for (a, t) in args.iter().zip(&ts) {
                    if matches!(t, T::Opt(_)) {
                        self.error(a.value.span, format!("`{n}` compares values: this one may be none (give it a default: `x ?? …`)"));
                        return T::Unknown;
                    }
                }
                // compared as `<=` compares them (units of one kind, one currency…)
                let first = ts[0].clone();
                let errors = self.diags.len();
                for (a, t) in args.iter().zip(&ts).skip(1) {
                    self.binary_types(BinOp::Le, first.clone(), t.clone(), a.value.span);
                }
                if self.diags.len() > errors {
                    return T::Unknown;
                }
                let mut r = first;
                for (a, t) in args.iter().zip(ts).skip(1) {
                    r = self.unify_at(r, t, a.value.span);
                }
                return r;
            }
            "now" | "today" => {
                if self.in_formula {
                    self.error(span, format!("{n}() is not allowed in a formula: formulas must give the same result every time (use `default` or an action)"));
                }
                if n == "today" {
                    // today(tz): the date in another zone than the project's
                    if let Some(a) = args.first() {
                        self.zone_arg(&a.value);
                    }
                    if args.len() > 1 {
                        self.error(span, "today() takes at most one argument, the time zone (`today(\"Europe/Rome\")`)");
                    }
                } else if !args.is_empty() {
                    self.error(span, "now() takes no argument: it is an instant, the same in every zone (`now().in(tz)` reads it in one)");
                }
                return if n == "now" { T::DateTime } else { T::Date };
            }
            "datetime" => {
                // datetime(date, "09:00", tz?): the instant of a wall-clock time in a zone
                let date = args.first().map(|a| self.infer(&a.value));
                if !matches!(
                    date.as_ref().map(|t| t.unopt()),
                    Some(T::Date) | Some(T::Unknown)
                ) {
                    self.error(span, "datetime() takes a date, a time of day and optionally a time zone: `datetime(due, \"09:00\")`");
                }
                match args.get(1) {
                    Some(a) => {
                        let t = self.infer(&a.value);
                        if !matches!(t.unopt(), T::Text(_) | T::Unknown) {
                            self.error(a.value.span, "the time of day is text: `\"09:00\"`");
                        }
                        if let ExprKind::Lit(Lit::Str(s)) = &a.value.kind {
                            if chrono::NaiveTime::parse_from_str(s, "%H:%M").is_err()
                                && chrono::NaiveTime::parse_from_str(s, "%H:%M:%S").is_err()
                            {
                                self.error(
                                    a.value.span,
                                    format!("`{s}` is not a time of day (`09:00`, `17:30:15`)"),
                                );
                            }
                        }
                    }
                    None => self.error(
                        span,
                        "datetime() needs the time of day: `datetime(due, \"09:00\")`",
                    ),
                }
                if let Some(a) = args.get(2) {
                    self.zone_arg(&a.value);
                }
                return T::DateTime;
            }
            "convert" => {
                let ts = self.args(args);
                let to = Self::kwarg(args, "to")
                    .map(|e| self.unit_expr(e))
                    .unwrap_or(Unit::Unknown);
                // without `rate=`, the rate is read from the exchange rates: a formula that
                // converts changes when they do
                if Self::kwarg(args, "rate").is_none() && self.m.entity("ExchangeRate").is_some() {
                    for f in ["base", "quote", "date", "rate"] {
                        self.record_read("ExchangeRate", f, span);
                    }
                }
                // an amount or a price, on a date
                if let Some((t, a)) = ts.first().zip(args.iter().find(|a| a.name.is_none())) {
                    if !matches!(
                        t.unopt(),
                        T::Money { .. } | T::Price { .. } | T::Unknown | T::Zero
                    ) {
                        self.error(
                            a.value.span,
                            format!("convert() converts an amount or a price, not {t}"),
                        );
                    }
                }
                if let Some(on) = Self::kwarg(args, "on") {
                    let t = self.type_only(on);
                    if !matches!(t.unopt(), T::Date | T::DateTime | T::Unknown) {
                        self.error(
                            on.span,
                            format!(
                                "convert(…, on=…) takes the date of the exchange rate, not {t}"
                            ),
                        );
                    }
                }
                return match ts.first().map(|t| t.unopt().clone()) {
                    Some(T::Money { .. }) => T::Money {
                        cur: to,
                        exact: true,
                    },
                    Some(T::Price { per, .. }) => T::Price {
                        cur: to,
                        per,
                        exact: true,
                    },
                    _ => T::Unknown,
                };
            }
            "why" => {
                self.args(args);
                return T::text();
            }
            "add" if self.local("__ledger").is_some() => {
                let ledger = match self.local("__ledger").map(|l| l.ty.clone()) {
                    Some(T::Ent(l)) => l,
                    _ => String::new(),
                };
                // the ledger as a whole depends on what is posted to it
                let saved = self.current.replace((ledger.clone(), "*".into()));
                for a in args {
                    self.infer(&a.value);
                }
                self.current = saved;
                self.check_ledger_add(args, span);
                return T::None;
            }
            "login" | "affected" | "count_distinct" | "add" | "provisional" | "sum" => {
                let ts = self.args(args);
                return match n {
                    "affected" | "count_distinct" => T::Num(Num::Int),
                    "provisional" | "sum" => ts.first().cloned().unwrap_or(T::Unknown),
                    // `login(…)` in tests, `add(…)`: statements, no value
                    _ => T::None,
                };
            }
            "Qty" => {
                self.args(args);
                let u = args
                    .get(1)
                    .map(|a| self.unit_expr(&a.value))
                    .unwrap_or(Unit::Unknown);
                return T::Qty {
                    unit: u,
                    exact: false,
                };
            }
            "Price" => {
                let ts = self.args(args);
                let per = Self::kwarg(args, "per")
                    .map(|e| self.unit_expr(e))
                    .unwrap_or(Unit::Unknown);
                let cur = match ts.first().map(|t| t.unopt().clone()) {
                    Some(T::Money { cur, .. }) => cur,
                    _ => Unit::Unknown,
                };
                return T::Price {
                    cur,
                    per,
                    exact: false,
                };
            }
            "DateRange" => {
                self.args(args);
                return T::DateRange;
            }
            _ => {}
        }
        if let Some(f) = self.m.function(n) {
            return self.call_fn_at(f, args, span);
        }
        if let Some(metric) = self.m.metrics.iter().find(|x| x.name == n && !x.control) {
            self.record_read("metric", n, span);
            let f = FnDef {
                name: n.to_string(),
                params: metric.params.clone(),
                ret: metric.ret.clone(),
                body: None,
                builtin: false,
                span: metric.span,
            };
            return self.call_fn_at(&f, args, span);
        }
        if let Some(ev) = self.m.event(n) {
            let fields: Vec<String> = ev.fields.iter().map(|(f, _)| f.clone()).collect();
            for a in args {
                self.infer(&a.value);
                if let Some(name) = &a.name {
                    if !fields.contains(name) {
                        self.error(a.value.span, format!("event `{n}` has no field `{name}`"));
                    }
                }
            }
            return T::Event(n.to_string());
        }
        if let Some(e) = self.m.entity(n) {
            return self.construct(e, args, span);
        }
        if let Some(v) = self.m.variant(n) {
            return self.variant_ctor(
                n,
                &v.fields.iter().map(|(f, _)| f.clone()).collect::<Vec<_>>(),
                args,
                span,
            );
        }
        if let Some(en) = self.entity {
            if let Some(a) = en.actions.iter().find(|a| a.name == n) {
                let ret = a.ret.clone();
                let ts = self.args(args);
                self.check_args(n, &a.params, args, &ts, span);
                // an action without a return type gives no value
                return ret
                    .map(|t| self.decl_ty(&t, &["self".into()]))
                    .unwrap_or(T::None);
            }
            if let Some(f) = en.methods.iter().find(|f| f.name == n) {
                return self.call_fn_at(f, args, span);
            }
        }
        self.name(n, span);
        self.args(args);
        T::Unknown
    }

    /// The arguments of a call against the parameters: their number, their names, their
    /// types. A parameter without a type takes anything.
    fn check_args(&mut self, name: &str, params: &[Param], args: &[Arg], ts: &[T], span: Span) {
        let positional = args.iter().filter(|a| a.name.is_none()).count();
        let n = params.len();
        let takes = |n: usize| match n {
            0 => "no arguments".to_string(),
            1 => "1 argument".to_string(),
            n => format!("{n} arguments"),
        };
        if positional > n {
            self.error(
                span,
                format!("`{name}` takes {}, not {positional}", takes(n)),
            );
            return;
        }
        for a in args {
            if let Some(an) = &a.name {
                if !params.iter().any(|p| &p.name == an) {
                    self.error(a.value.span, format!("`{name}` has no argument `{an}`"));
                }
            }
        }
        // the types of the parameters, as their definition reads them (its own errors are
        // reported there, not at each call)
        let saved = std::mem::replace(&mut self.scopes, vec![HashMap::new()]);
        let n_diags = self.diags.len();
        for p in params {
            self.bind(&p.name, T::Unknown);
        }
        let wants: Vec<Option<T>> = params
            .iter()
            .map(|p| p.ty.as_ref().map(|t| self.decl_ty(t, &["self".into()])))
            .collect();
        self.diags.truncate(n_diags);
        self.scopes = saved;
        let param_names: Vec<&str> = params.iter().map(|p| p.name.as_str()).collect();
        for (i, p) in params.iter().enumerate() {
            let found = args
                .iter()
                .position(|a| a.name.as_deref() == Some(&p.name))
                .or_else(|| {
                    args.iter()
                        .enumerate()
                        .filter(|(_, a)| a.name.is_none())
                        .nth(i)
                        .map(|(k, _)| k)
                });
            let Some(k) = found else {
                if p.default.is_none() {
                    self.error(
                        span,
                        format!("`{name}` takes {}: `{}` is missing", takes(n), p.name),
                    );
                }
                continue;
            };
            let Some(want) = wants[i].clone() else {
                continue;
            };
            // a unit read from the data (`Qty<uom>` of a method: the receiver's unit, `Money`
            // of the argument's own currency) is checked when the program runs; one written out
            // (`Money<EUR>`) is checked here
            let _ = &param_names;
            let want = map_units(want, &|u| match &u {
                Unit::Const(c) if self.units.contains_key(c) || self.currencies.contains(c) => u,
                _ => Unit::Unknown,
            });
            let at = ts.get(k).cloned().unwrap_or(T::Unknown);
            self.assign(
                &want,
                &at,
                args[k].value.span,
                &format!("the argument `{}` of `{name}`", p.name),
            );
        }
    }

    fn call_fn_at(&mut self, f: &FnDef, args: &[Arg], span: Span) -> T {
        let ts = self.args(args);
        self.check_args(&f.name, &f.params, args, &ts, span);
        let Some(ret) = &f.ret else { return T::Unknown };
        let local = {
            let saved = std::mem::replace(&mut self.scopes, vec![HashMap::new()]);
            for p in &f.params {
                self.bind(&p.name, T::Unknown);
            }
            let t = self.decl_ty(ret, &["self".into()]);
            self.scopes = saved;
            t
        };
        // substitute parameter roots with the arguments
        let mut subst: HashMap<String, (Option<Vec<String>>, T)> = HashMap::new();
        for (i, p) in f.params.iter().enumerate() {
            let arg = args
                .iter()
                .find(|a| a.name.as_deref() == Some(&p.name))
                .or_else(|| args.get(i).filter(|a| a.name.is_none()));
            if let Some(a) = arg {
                let at = ts
                    .get(args.iter().position(|x| std::ptr::eq(x, a)).unwrap())
                    .cloned()
                    .unwrap_or(T::Unknown);
                subst.insert(p.name.clone(), (self.path(&a.value), at));
            }
        }
        map_units(local, &|u| match u {
            Unit::Path(p) => match subst.get(&p[0]) {
                Some((_, T::Money { cur, .. })) if p.len() == 2 && p[1] == "currency" => {
                    cur.clone()
                }
                Some((Some(ap), _)) => {
                    let mut out = ap.clone();
                    out.extend(p[1..].iter().cloned());
                    Unit::Path(out)
                }
                Some(_) => Unit::Unknown,
                None => Unit::Path(p),
            },
            other => other,
        })
    }

    fn unit_expr(&mut self, e: &Expr) -> Unit {
        match &e.kind {
            ExprKind::Name(n) if self.currencies.contains(n) || self.units.contains_key(n) => {
                Unit::Const(n.clone())
            }
            _ => self.path(e).map(Unit::Path).unwrap_or(Unit::Unknown),
        }
    }

    fn construct(&mut self, e: &'m Entity, args: &[Arg], span: Span) -> T {
        for a in args {
            if let Some(n) = &a.name {
                self.record_write(&e.name, n, a.value.span);
            }
            let vt = self.infer(&a.value);
            let Some(name) = &a.name else {
                self.error(
                    a.value.span,
                    format!(
                        "`{}(…)` takes named arguments: `{}(field=value)`",
                        e.name, e.name
                    ),
                );
                continue;
            };
            match self.m.find_field(e, name) {
                None => {
                    self.error(a.value.span, format!("`{}` has no field `{name}`", e.name));
                }
                Some(f) if f.kind == FieldKind::Formula => {
                    self.error(
                        a.value.span,
                        format!("`{name}` is a formula: it cannot be set"),
                    );
                }
                Some(_) if matches!(&a.value.kind, ExprKind::Name(n) if self.m.initial_state(e, name).is_some_and(|i| &i != n) && e.flows.iter().any(|fl| fl.field == *name && fl.transitions.iter().any(|t| t.to == *n || t.from.contains(n)))) =>
                {
                    let initial = self.m.initial_state(e, name).unwrap_or_default();
                    self.error(a.value.span, format!("`{}.{name}` changes only through its flow: a new {} starts in {initial}", e.name, e.name));
                }
                Some(f) => {
                    if let Some(ty) = &f.ty {
                        let saved_entity = self.entity;
                        let saved_scopes =
                            std::mem::replace(&mut self.scopes, vec![HashMap::new()]);
                        self.entity = Some(e);
                        let d = self.decl_ty_field(ty, f.per_company);
                        self.entity = saved_entity;
                        self.scopes = saved_scopes;
                        let d = self.rebase(d, None, None);
                        self.assign(&d, &vt, a.value.span, "field");
                    }
                }
            }
        }
        let _ = span;
        T::Ent(e.name.clone())
    }

    /// A format spec in an f-string fits the value: decimals for numbers, amounts, prices and
    /// quantities, zero padding for plain numbers.
    fn check_format(&mut self, t: &T, spec: &FormatSpec, span: Span) {
        let t = t.unopt();
        let plain = matches!(t, T::Num(_) | T::Zero | T::Unknown);
        let measure = plain || matches!(t, T::Money { .. } | T::Price { .. } | T::Qty { .. });
        if let (Some(p), false) = (spec.precision, measure) {
            self.error(span, format!("the format `.{p}` applies to numbers, amounts, prices and quantities, not to {t}"));
        }
        if spec.zero && !plain {
            self.error(
                span,
                format!(
                    "`0` padding applies to numbers, not to {t}: use a width (`{{x:{}}}`)",
                    spec.width
                ),
            );
        }
    }

    /// `Discount(off=10%)` or `Fixed(8.00 EUR)`: a variant with data, its fields by name or in
    /// declared order.
    fn variant_ctor(&mut self, n: &str, fields: &[String], args: &[Arg], span: Span) -> T {
        self.args(args);
        if fields.is_empty() {
            self.error(
                span,
                format!("`{n}` has no fields: write `{n}` without parentheses"),
            );
            return T::Variant(n.to_string());
        }
        let positional = args.iter().filter(|a| a.name.is_none()).count();
        if positional > fields.len() {
            self.error(
                span,
                format!("`{n}` has {} field(s): {}", fields.len(), fields.join(", ")),
            );
        }
        for a in args {
            if let Some(name) = &a.name {
                if !fields.contains(name) {
                    self.error(a.value.span, format!("`{n}` has no field `{name}`"));
                }
            }
        }
        for (i, f) in fields.iter().enumerate() {
            let named = args.iter().any(|a| a.name.as_deref() == Some(f.as_str()));
            if !named && i >= positional {
                self.error(span, format!("`{n}` needs `{f}`"));
            }
        }
        T::Variant(n.to_string())
    }

    fn check_ledger_add(&mut self, args: &[Arg], span: Span) {
        let Some(T::Ent(ledger)) = self.local("__ledger").map(|l| l.ty.clone()) else {
            return;
        };
        let Some(l) = self.m.entity(&ledger) else {
            return;
        };
        for a in args {
            match &a.name {
                Some(n) if l.field(n).is_some() || n == "date" => {}
                Some(n) => self.error(
                    a.value.span,
                    format!("ledger `{ledger}` has no column `{n}`"),
                ),
                None => self.error(
                    span,
                    "add() takes named columns: add(product=…, qty=…)".to_string(),
                ),
            }
        }
    }

    // ---- methods ----------------------------------------------------------------------

    fn lambda(
        &mut self,
        args: &[Arg],
        idx: usize,
        name: Option<&str>,
        params: &[T],
        facts: &[Fact],
    ) -> T {
        let arg = match name {
            Some(n) => args.iter().find(|a| a.name.as_deref() == Some(n)),
            None => args.iter().filter(|a| a.name.is_none()).nth(idx),
        };
        let Some(arg) = arg else { return T::Unknown };
        match &arg.value.kind {
            ExprKind::Lambda { params: ps, body } => {
                self.push();
                // a parameter is a value of its own: what tests said of an outer one of its name
                // does not hold of it
                let outer = self.narrowed.clone();
                self.narrowed
                    .retain(|(q, _)| !q.first().is_some_and(|r| ps.contains(r)));
                for (i, p) in ps.iter().enumerate() {
                    self.bind(p, params.get(i).cloned().unwrap_or(T::Unknown));
                    if i == 0 && !facts.is_empty() {
                        self.facts.insert(p.clone(), facts.to_vec());
                    }
                }
                let t = self.infer(body);
                let t = self.settle(t);
                for p in ps {
                    self.facts.remove(p);
                }
                self.narrowed = outer;
                self.pop();
                t
            }
            _ => self.infer(&arg.value),
        }
    }

    /// Facts `x.rel == target` from the conjuncts of a `where` lambda.
    /// What a ledger's row rules tell of rows whose columns are known: with
    /// `check product == lot.product`, the rows of one lot are of one product (the lot's), so
    /// their `Qty<product.uom>` is in one unit. The rule holds on every row the ledger takes.
    fn ledger_facts(&self, ent: &str, facts: &[Fact]) -> Vec<Fact> {
        fn names(e: &Expr) -> Option<Vec<String>> {
            match &e.kind {
                ExprKind::Name(n) => Some(vec![n.clone()]),
                ExprKind::Field {
                    base,
                    name,
                    optional: false,
                } => {
                    let mut p = names(base)?;
                    p.push(name.clone());
                    Some(p)
                }
                _ => None,
            }
        }
        let Some(e) = self.m.entity(ent).filter(|e| e.is_ledger) else {
            return Vec::new();
        };
        let mut out: Vec<Fact> = Vec::new();
        for c in e.checks.iter().filter(|c| c.per.is_empty() && !c.warn) {
            let mut stack = vec![&c.cond];
            while let Some(x) = stack.pop() {
                match &x.kind {
                    ExprKind::Binary {
                        op: BinOp::And,
                        lhs,
                        rhs,
                    } => {
                        stack.push(lhs);
                        stack.push(rhs);
                    }
                    ExprKind::Binary {
                        op: BinOp::Eq,
                        lhs,
                        rhs,
                    } => {
                        let (Some(a), Some(b)) = (names(lhs), names(rhs)) else {
                            continue;
                        };
                        for (a, b) in [(&a, &b), (&b, &a)] {
                            // `a == b.rest`: known when the rows' `b` is
                            let known = facts.iter().chain(out.iter()).any(|f| &f.rel == a);
                            if known {
                                continue;
                            }
                            if let Some(f) = facts.iter().find(|f| f.rel[..] == b[..1]) {
                                let mut target = f.target.clone();
                                target.extend(b[1..].iter().cloned());
                                out.push(Fact {
                                    rel: a.clone(),
                                    target,
                                });
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        out
    }

    fn where_facts(&self, args: &[Arg]) -> Vec<Fact> {
        let Some(Arg {
            value:
                Expr {
                    kind: ExprKind::Lambda { params, body },
                    ..
                },
            ..
        }) = args.first()
        else {
            return Vec::new();
        };
        let Some(p) = params.first() else {
            return Vec::new();
        };
        let mut out = Vec::new();
        let mut stack = vec![body.as_ref()];
        while let Some(e) = stack.pop() {
            match &e.kind {
                ExprKind::Binary {
                    op: BinOp::And,
                    lhs,
                    rhs,
                } => {
                    stack.push(lhs);
                    stack.push(rhs);
                }
                ExprKind::Binary {
                    op: BinOp::Eq,
                    lhs,
                    rhs,
                } => {
                    for (a, b) in [(lhs, rhs), (rhs, lhs)] {
                        if let Some(rel) = rel_path(a, p) {
                            if rel_path(b, p).is_none() {
                                if let Some(target) = self.path(b) {
                                    out.push(Fact { rel, target });
                                }
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        out
    }

    /// A time zone argument: text, and a known zone when it is written out.
    fn zone_arg(&mut self, e: &Expr) {
        let t = self.infer(e);
        if !matches!(t.unopt(), T::Text(_) | T::Unknown) {
            self.error(e.span, "a time zone is text: an IANA name such as `\"Europe/Rome\"`, or a field holding one");
        }
        if let ExprKind::Lit(Lit::Str(s)) = &e.kind {
            if !typerule_sema::is_timezone(s) {
                self.error(e.span, format!("`{s}` is not a time zone (an IANA name such as `Europe/Rome`, `America/New_York` or `UTC`)"));
            }
        }
    }

    fn method(
        &mut self,
        base: &T,
        bpath: Option<Vec<String>>,
        name: &str,
        args: &[Arg],
        span: Span,
    ) -> T {
        // a map's keys and values, a Json value's accessors: check/maps.rs
        if let Some(t) = self.map_method(base, name, args, span) {
            return t;
        }
        // collection-like receivers
        let coll = match base {
            T::Coll { elem, set, facts } => Some(((**elem).clone(), *set, facts.clone())),
            T::Table(n) => Some((T::Ent(n.clone()), false, Vec::new())),
            _ => None,
        };
        if let Some((elem, set, facts)) = coll {
            // median, percentile, variance, stddev: check/stdlib.rs
            if let Some(t) = self.stats_method(&elem, &facts, name, args, span) {
                return t;
            }
            let is_table = matches!(base, T::Table(_));
            return self.coll_method(elem, set, facts, is_table, name, args, span);
        }
        // pow, sqrt, ln, exp: check/stdlib.rs
        if let Some(t) = self.number_method(base, name, args, span) {
            return t;
        }
        match base {
            T::Ent(en) => {
                let Some(e) = self.m.entity(en) else {
                    self.args(args);
                    return T::Unknown;
                };
                if let Some(a) = e.actions.iter().find(|a| a.name == name) {
                    let ret = a.ret.clone();
                    let ts = self.args(args);
                    self.check_args(name, &a.params, args, &ts, span);
                    return ret
                        .map(|t| {
                            let d = self.decl_ty(&t, &["self".into()]);
                            self.rebase(d, bpath.as_deref(), None)
                        })
                        .unwrap_or(T::None);
                }
                if let Some(f) = e.methods.iter().find(|f| f.name == name) {
                    let f = f.clone();
                    let saved = self.entity;
                    let t = self.call_fn_at(&f, args, span);
                    self.entity = saved;
                    return self.rebase(t, bpath.as_deref(), None);
                }
                if self.is_flow_action(e, name) {
                    let ts = self.args(args);
                    self.check_args(name, &[], args, &ts, span);
                    return T::None;
                }
                match name {
                    "copy" => {
                        let en = en.clone();
                        if let Some(ent) = self.m.entity(&en) {
                            self.construct(ent, args, span);
                        }
                        return T::Ent(en);
                    }
                    "closure" => {
                        let elem = T::Ent(en.clone());
                        let r = self.lambda(args, 0, None, std::slice::from_ref(&elem), &[]);
                        let inner = match r.unopt() {
                            T::Coll { elem, .. } => (**elem).clone(),
                            other => other.clone(),
                        };
                        return T::Coll {
                            elem: Box::new(inner),
                            set: true,
                            facts: Vec::new(),
                        };
                    }
                    "as_of" | "explain" => {
                        self.args(args);
                        let how = if name == "as_of" {
                            "read the history through the API (`GET /v1/records/{entity}/{id}/history`)"
                        } else {
                            "use `why(record)`"
                        };
                        self.error(
                            span,
                            format!("`{name}` is not available in expressions: {how}"),
                        );
                        return T::Unknown;
                    }
                    _ => {}
                }
                let en = en.clone();
                self.args(args);
                if e.kind != EntityKind::Trait {
                    self.error(span, format!("`{en}` has no action or method `{name}`"));
                }
                T::Unknown
            }
            T::Money { cur, exact } => {
                self.args(args);
                match name {
                    "round" => T::Money {
                        cur: cur.clone(),
                        exact: false,
                    },
                    "abs" => T::Money {
                        cur: cur.clone(),
                        exact: *exact,
                    },
                    _ => self.unknown_method(base, name, span),
                }
            }
            T::Price { cur, per, exact } => match name {
                "round" => {
                    self.args(args);
                    T::Price {
                        cur: cur.clone(),
                        per: per.clone(),
                        exact: false,
                    }
                }
                "to" => {
                    self.args(args);
                    let u = args
                        .first()
                        .map(|a| self.unit_expr(&a.value))
                        .unwrap_or(Unit::Unknown);
                    if !self.same_unit(per, &u, false) {
                        let note = self.kinds_note(per, &u);
                        self.error(
                            span,
                            format!(
                                "cannot convert {base} to a price per {}: different kinds of unit{note}",
                                u.show()
                            ),
                        );
                    }
                    T::Price {
                        cur: cur.clone(),
                        per: u,
                        exact: *exact,
                    }
                }
                "abs" => base.clone(),
                _ => self.unknown_method(base, name, span),
            },
            T::Qty { unit, exact } => match name {
                "to" => {
                    self.args(args);
                    let u = args
                        .first()
                        .map(|a| self.unit_expr(&a.value))
                        .unwrap_or(Unit::Unknown);
                    if !self.same_unit(unit, &u, false) {
                        let note = self.kinds_note(unit, &u);
                        self.error(
                            span,
                            format!(
                                "cannot convert {base} to {}: different kinds of unit{note}",
                                u.show()
                            ),
                        );
                    }
                    T::Qty {
                        unit: u,
                        exact: *exact,
                    }
                }
                "round" | "round_up" => {
                    self.args(args);
                    T::Qty {
                        unit: unit.clone(),
                        exact: false,
                    }
                }
                "abs" => base.clone(),
                _ => self.unknown_method(base, name, span),
            },
            T::Duration => {
                self.args(args);
                match name {
                    "to" => T::Qty {
                        unit: args
                            .first()
                            .map(|a| self.unit_expr(&a.value))
                            .unwrap_or(Unit::Unknown),
                        exact: false,
                    },
                    _ => self.unknown_method(base, name, span),
                }
            }
            T::Num(_) | T::Zero => {
                self.args(args);
                match name {
                    "as_percent" => T::Num(Num::Percent),
                    "abs" | "round" => base.clone(),
                    _ => self.unknown_method(base, name, span),
                }
            }
            T::Text(_) => {
                self.args(args);
                match name {
                    "len" | "sequence_part" => T::Num(Num::Int),
                    "starts_with" | "contains" | "ends_with" => T::Bool,
                    "upper" | "lower" | "trim" | "take" | "initials" => T::text(),
                    _ => self.unknown_method(base, name, span),
                }
            }
            T::DateTime if name == "in" => {
                match args {
                    [a] => self.zone_arg(&a.value),
                    _ => self.error(span, "`in` takes the time zone: `dt.in(\"Europe/Rome\").hour`, `dt.in(customer.timezone).date`"),
                }
                T::Ent("ZonedTime".into())
            }
            T::Date | T::DateTime => {
                self.args(args);
                match name {
                    "end_of_month" | "start_of_month" => base.clone(),
                    _ => self.unknown_method(base, name, span),
                }
            }
            T::DateRange => {
                self.args(args);
                match name {
                    "contains" => T::Bool,
                    _ => self.unknown_method(base, name, span),
                }
            }
            // what the checker cannot see into (a value it does not know, the session, a
            // function, a tuple, an event): the run decides
            T::Unknown | T::Current | T::Fn { .. } | T::Tuple(_) | T::Event(_) | T::Opt(_) => {
                self.args(args);
                T::Unknown
            }
            // a value with no methods at all (`true.round()`, `Red.round()`, `none.round()`)
            _ => {
                self.args(args);
                self.unknown_method(base, name, span)
            }
        }
    }

    /// A condition is true or false: never a number, a text, a record, nor a value that may
    /// be none (`not none` would be true, a filter on it would drop or keep by accident).
    fn condition(&mut self, t: &T, span: Span, what: &str) {
        match t {
            T::Bool | T::Unknown => {}
            T::Opt(inner) if matches!(**inner, T::Bool | T::Unknown) => self.error(
                span,
                format!("{what} takes a condition, and this one may be none: compare it (`x == true`) or give a default (`x ?? false`)"),
            ),
            other => self.error(
                span,
                format!("{what} takes a condition, true or false, not {other}"),
            ),
        }
    }

    /// The condition of a predicate (`where`, `any`, …): the result of its function.
    fn predicate(&mut self, args: &[Arg], params: &[T], facts: &[Fact], what: &str) {
        let t = self.lambda(args, 0, None, params, facts);
        let arg = args.iter().find(|a| a.name.is_none());
        if let Some(arg) = arg {
            let span = match &arg.value.kind {
                ExprKind::Lambda { body, .. } => body.span,
                _ => arg.value.span,
            };
            let t = match t {
                T::Fn { ret, .. } => *ret,
                t => t,
            };
            self.condition(&t, span, what);
        }
    }

    fn unknown_method(&mut self, base: &T, name: &str, span: Span) -> T {
        self.error(span, format!("{base} has no method `{name}`"));
        T::Unknown
    }

    #[allow(clippy::too_many_arguments)]
    fn coll_method(
        &mut self,
        elem: T,
        set: bool,
        facts: Vec<Fact>,
        is_table: bool,
        name: &str,
        args: &[Arg],
        span: Span,
    ) -> T {
        let same = |facts: Vec<Fact>| T::Coll {
            elem: Box::new(elem.clone()),
            set,
            facts,
        };
        match name {
            "where" => {
                self.predicate(args, std::slice::from_ref(&elem), &facts, "`where`");
                let mut f = facts.clone();
                f.extend(self.where_facts(args));
                if let T::Ent(n) = elem.unopt() {
                    let derived = self.ledger_facts(n, &f);
                    f.extend(derived);
                }
                // the elements that pass: what the test proved of them
                T::Coll {
                    elem: Box::new(self.passed(args, &elem)),
                    set,
                    facts: f,
                }
            }
            "all" if is_table && args.is_empty() => same(facts),
            "all" | "any" | "none" => {
                if !args.is_empty() {
                    let what = format!("`{name}`");
                    self.predicate(args, std::slice::from_ref(&elem), &facts, &what);
                }
                T::Bool
            }
            "count" => {
                if !args.is_empty() {
                    self.predicate(args, std::slice::from_ref(&elem), &facts, "`count`");
                }
                T::Num(Num::Int)
            }
            "contains" => {
                self.args(args);
                T::Bool
            }
            "is_contiguous" => T::Bool,
            "distinct" => same(facts),
            // the texts one after the other, with a separator between them
            "join" => {
                let sep = args.first().map(|a| self.infer(&a.value));
                if args.len() != 1 || args[0].name.is_some() {
                    self.error(span, "`join` takes the separator: `names.join(\", \")`");
                } else if !matches!(
                    sep.as_ref().map(|t| t.unopt()),
                    Some(T::Text(_) | T::Unknown)
                ) {
                    self.error(
                        args[0].value.span,
                        format!("the separator of `join` is text, not {}", sep.unwrap()),
                    );
                }
                if !matches!(elem.unopt(), T::Text(_) | T::Unknown) {
                    self.error(span, format!("`join` joins texts, not {elem}: turn them into text first (`.map(x => f\"{{x}}\")`)"));
                } else if matches!(elem, T::Opt(_)) {
                    self.error(span, "`join` joins texts: some of these may be none (leave them out with `where`, or give a default)");
                }
                T::Text("Text")
            }
            "first" | "last" => {
                // `first(n)` / `last(n)`: the first or last n elements
                let counted = matches!(args, [Arg { name: None, value, .. }] if !matches!(value.kind, ExprKind::Lambda { .. }));
                if counted {
                    let n = self.infer(&args[0].value);
                    if !matches!(n.unopt(), T::Num(Num::Int) | T::Unknown | T::Zero) {
                        self.error(span, format!("{name}(n) takes a whole number, not {n}"));
                    }
                    return T::Coll {
                        elem: Box::new(elem),
                        set: false,
                        facts,
                    };
                }
                if !args.is_empty() {
                    self.lambda(args, 0, None, std::slice::from_ref(&elem), &facts);
                    return T::opt(self.passed(args, &elem));
                }
                T::opt(elem)
            }
            "single" => {
                if !args.is_empty() {
                    self.lambda(args, 0, None, std::slice::from_ref(&elem), &facts);
                    return self.passed(args, &elem);
                }
                elem
            }
            "find" => {
                self.lambda(args, 0, None, std::slice::from_ref(&elem), &facts);
                T::opt(self.passed(args, &elem))
            }
            "last_by" => {
                self.lambda(args, 0, None, std::slice::from_ref(&elem), &facts);
                T::opt(elem)
            }
            "sort_by" => {
                self.lambda(args, 0, None, std::slice::from_ref(&elem), &facts);
                T::list(elem)
            }
            "max" | "min" => {
                let r = if args.is_empty() {
                    elem.clone()
                } else {
                    self.lambda(args, 0, None, std::slice::from_ref(&elem), &facts)
                };
                // amounts in a currency of each element, quantities in a unit of each: no order
                let param = match args.first().map(|a| &a.value.kind) {
                    Some(ExprKind::Lambda { params, .. }) => params.first().cloned(),
                    _ => None,
                };
                if let Some(p) = param {
                    let depends = |u: &Unit| {
                        u.root() == Some(p.as_str()) || matches!(u, Unit::OneOf(us) if us.len() > 1)
                    };
                    let what = if name == "min" {
                        "the smallest"
                    } else {
                        "the largest"
                    };
                    match r.unopt() {
                        T::Money { cur, .. } | T::Price { cur, .. } if depends(cur) => self.error(span, format!("cannot take {what} of {r}: amounts in different currencies (each `{p}` has its own); convert them first")),
                        T::Qty { unit, .. } | T::Price { per: unit, .. } if depends(unit) => self.error(span, format!("cannot take {what} of {r}: quantities in different units (each `{p}` has its own); convert them with .to() first")),
                        _ => {}
                    }
                }
                T::opt(r.unopt().clone())
            }
            "avg" => {
                // the mean of the values that are not none; none for no value; weighted with
                // `by=x => w`
                if args.iter().any(|a| a.name.as_deref() == Some("by")) {
                    let w = self.lambda(args, 0, Some("by"), std::slice::from_ref(&elem), &facts);
                    if !matches!(w.unopt(), T::Num(_) | T::Zero | T::Unknown) {
                        self.error(span, format!("the weights of `avg(by=…)` are numbers, not {w} (the bare number of a quantity: `.raw`)"));
                    }
                }
                let r = if args.iter().all(|a| a.name.is_some()) {
                    elem.clone()
                } else {
                    self.lambda(args, 0, None, std::slice::from_ref(&elem), &facts)
                };
                let param = match args.first().map(|a| &a.value.kind) {
                    Some(ExprKind::Lambda { params, .. }) => params.first().cloned(),
                    _ => None,
                };
                if let Some(p) = param {
                    // a unit of each element: read from it, or one of several
                    let depends = |u: &Unit| {
                        u.root() == Some(p.as_str()) || matches!(u, Unit::OneOf(us) if us.len() > 1)
                    };
                    match &r {
                        T::Money { cur, .. } if depends(cur) => self.error(span, format!("cannot average {r}: amounts in different currencies (each `{p}` has its own); convert them first")),
                        T::Qty { unit, .. } if depends(unit) => self.error(span, format!("cannot average {r}: quantities in different units (each `{p}` has its own); convert them with .to() first")),
                        _ => {}
                    }
                }
                match r.unopt() {
                    T::Num(Num::Int) | T::Zero => T::opt(T::Num(Num::Decimal)),
                    T::Money { cur, .. } => T::opt(T::Money {
                        cur: cur.clone(),
                        exact: false,
                    }),
                    T::Qty { unit, .. } => T::opt(T::Qty {
                        unit: unit.clone(),
                        exact: false,
                    }),
                    T::Price { cur, per, .. } => T::opt(T::Price {
                        cur: cur.clone(),
                        per: per.clone(),
                        exact: false,
                    }),
                    T::Num(n) => T::opt(T::Num(n.clone())),
                    T::Duration => T::opt(T::Duration),
                    T::Unknown => T::Unknown,
                    other => {
                        let other = other.clone();
                        self.error(span, format!("cannot average {other}: numbers, amounts, quantities, prices or durations only"));
                        T::Unknown
                    }
                }
            }
            "map" => {
                let r = self.lambda(args, 0, None, std::slice::from_ref(&elem), &facts);
                T::list(r)
            }
            "flat_map" => {
                let r = self.lambda(args, 0, None, std::slice::from_ref(&elem), &facts);
                let inner = match r {
                    T::Coll { elem, .. } => *elem,
                    T::Opt(i) => *i,
                    other => other,
                };
                T::list(inner)
            }
            "sum" => {
                let r = if args.is_empty() {
                    elem.clone()
                } else {
                    self.lambda(args, 0, None, std::slice::from_ref(&elem), &facts)
                };
                // the result's unit must not depend on the element
                let param = match args.first().map(|a| &a.value.kind) {
                    Some(ExprKind::Lambda { params, .. }) => params.first().cloned(),
                    _ => None,
                };
                if let Some(p) = param {
                    // a unit of each element: read from it, or one of several
                    let depends = |u: &Unit| {
                        u.root() == Some(p.as_str()) || matches!(u, Unit::OneOf(us) if us.len() > 1)
                    };
                    match &r {
                        T::Money { cur, .. } if depends(cur) => {
                            self.error(span, format!("cannot sum {r}: amounts in different currencies (each `{p}` has its own); convert them first"));
                        }
                        T::Qty { unit, .. } if depends(unit) => {
                            // rows of a ledger: a key may fix the unit, which a row rule says
                            let hint = match (elem.unopt(), unit) {
                                (T::Ent(n), Unit::Path(path))
                                    if self.m.entity(n).is_some_and(|e| e.is_ledger)
                                        && path.len() >= 3 =>
                                {
                                    format!(", or say which key fixes `{}` with a rule of the ledger's rows (`check {} == <key>.{}`)", path[1], path[1], path[1])
                                }
                                _ => String::new(),
                            };
                            self.error(span, format!("cannot sum {r}: quantities in different units (each `{p}` has its own); convert them with .to() first{hint}"));
                        }
                        _ => {}
                    }
                }
                if matches!(r.unopt(), T::Money { .. } | T::Qty { .. } | T::Price { .. }) {
                    self.sum_types.insert(span, r.unopt().clone());
                }
                match r {
                    T::Num(Num::Int) => T::Num(Num::Int),
                    other => other,
                }
            }
            "group_by" => {
                // one or two keys: groups `(key, items)` or `(key, key2, items)`
                let positional = args.iter().filter(|a| a.name.is_none()).count();
                if positional == 0 || positional > 2 || args.iter().any(|a| a.name.is_some()) {
                    self.error(span, "group_by takes one or two keys: group_by(x => key) or group_by(x => key, x => key2)");
                }
                let k = self.lambda(args, 0, None, std::slice::from_ref(&elem), &facts);
                let items = T::Coll {
                    elem: Box::new(elem.clone()),
                    set: false,
                    facts: facts.clone(),
                };
                let mut fields = vec![(Some("key".into()), k)];
                if positional == 2 {
                    let k2 = self.lambda(args, 1, None, std::slice::from_ref(&elem), &facts);
                    fields.push((Some("key2".into()), k2));
                }
                fields.push((Some("items".into()), items));
                T::list(T::Tuple(fields))
            }
            "allocate" => {
                let total = args
                    .first()
                    .map(|a| self.infer(&a.value))
                    .unwrap_or(T::Unknown);
                self.lambda(args, 0, Some("by"), std::slice::from_ref(&elem), &facts);
                let share = total.unopt().clone().with_exact(false);
                T::list(T::Tuple(vec![
                    (Some("item".into()), elem.clone()),
                    (Some("share".into()), share),
                ]))
            }
            _ => {
                self.args(args);
                self.error(span, format!("collections have no method `{name}`"));
                T::Unknown
            }
        }
    }
}

const BUILTIN_FNS: &[&str] = &[
    "convert",
    "today",
    "now",
    "datetime",
    "why",
    "login",
    "affected",
    "count_distinct",
    "add",
    "provisional",
    "sum",
    "Qty",
    "Price",
    "DateRange",
    "some",
];

/// The names a function of the program may not take: the builtin functions, the documents'
/// `render`/`zpl`, the signatures, and `add` of the postings to a ledger.
const RESERVED_FNS: &[&str] = &[
    "convert",
    "today",
    "now",
    "datetime",
    "why",
    "login",
    "affected",
    "count_distinct",
    "add",
    "provisional",
    "sum",
    "some",
    "render",
    "zpl",
    "sign",
    "p7m",
    "xades",
    "pgp_sign",
    "pgp_encrypt",
    "next_number",
];

/// The statements end with a `return` or a `fail` on every path.
fn always_returns(stmts: &[Stmt]) -> bool {
    stmts.iter().any(|s| match &s.kind {
        StmtKind::Return(_) | StmtKind::Fail(_) => true,
        StmtKind::If {
            then,
            otherwise: Some(o),
            ..
        } => always_returns(then) && always_returns(o),
        StmtKind::Block { body, .. } | StmtKind::As { body, .. } => always_returns(body),
        _ => false,
    })
}

/// `g`, `g or kg`, `g, kg or l`.
fn one_of(vs: &[String]) -> String {
    match vs {
        [] => "none of its values".into(),
        [v] => v.clone(),
        [init @ .., last] => format!("{} or {last}", init.join(", ")),
    }
}

fn is_none(e: &Expr) -> bool {
    matches!(e.kind, ExprKind::Lit(Lit::None))
}

/// `x.a.b` → `[a, b]` when rooted at `param`.
fn rel_path(e: &Expr, param: &str) -> Option<Vec<String>> {
    match &e.kind {
        ExprKind::Name(n) if n == param => Some(Vec::new()),
        ExprKind::Field { base, name, .. } => {
            let mut p = rel_path(base, param)?;
            p.push(name.clone());
            Some(p)
        }
        _ => None,
    }
    .filter(|p: &Vec<String>| !p.is_empty() || matches!(e.kind, ExprKind::Name(_)))
}

/// A path relative to an instance of `e`: `payment.currency` → `[payment, currency]`.
fn entity_rel_path(x: &Expr, e: &Entity, m: &Model) -> Option<Vec<String>> {
    match &x.kind {
        ExprKind::Name(n) if m.find_field(e, n).is_some() => Some(vec![n.clone()]),
        ExprKind::Field { base, name, .. } => {
            let mut p = entity_rel_path(base, e, m)?;
            p.push(name.clone());
            Some(p)
        }
        _ => None,
    }
}

fn call_parts(e: &Expr) -> Option<(&str, &[Arg])> {
    match &e.kind {
        ExprKind::Call { callee, args } => match &callee.kind {
            ExprKind::Name(n) => Some((n.as_str(), args.as_slice())),
            _ => None,
        },
        _ => None,
    }
}

fn str_arg(args: &[Arg], name: &str) -> Option<String> {
    args.iter()
        .find(|a| a.name.as_deref() == Some(name))
        .and_then(|a| match &a.value.kind {
            ExprKind::Lit(Lit::Str(s)) => Some(s.clone()),
            _ => None,
        })
}

fn map_units(t: T, f: &dyn Fn(Unit) -> Unit) -> T {
    match t {
        T::Money { cur, exact } => T::Money { cur: f(cur), exact },
        T::Price { cur, per, exact } => T::Price {
            cur: f(cur),
            per: f(per),
            exact,
        },
        T::Qty { unit, exact } => T::Qty {
            unit: f(unit),
            exact,
        },
        T::Opt(i) => T::Opt(Box::new(map_units(*i, f))),
        T::Coll { elem, set, facts } => T::Coll {
            elem: Box::new(map_units(*elem, f)),
            set,
            facts,
        },
        T::Tuple(items) => T::Tuple(
            items
                .into_iter()
                .map(|(n, t)| (n, map_units(t, f)))
                .collect(),
        ),
        other => other,
    }
}

fn unify(a: T, b: T) -> T {
    match (a, b) {
        (T::Unknown, b) => b,
        (a, T::Unknown) => a,
        (T::None, b) => T::opt(b),
        (a, T::None) => T::opt(a),
        (T::Zero, b) => b,
        (a, T::Zero) => a,
        // a value of either branch: those either may have
        (T::Refined { of: a, at: x }, T::Refined { of: b, at: y }) if a == b => {
            let at = either(&x, &y);
            if at.is_empty() {
                *a
            } else {
                T::Refined { of: a, at }
            }
        }
        (T::Refined { of, .. }, b) => unify(*of, b),
        (a, T::Refined { of, .. }) => unify(a, *of),
        (
            T::Enum { name, variants: va },
            T::Enum {
                name: n2,
                variants: vb,
            },
        ) if name == n2 => {
            let mut variants = va;
            variants.extend(
                vb.into_iter()
                    .filter(|v| !variants.contains(v))
                    .collect::<Vec<_>>(),
            );
            T::Enum { name, variants }
        }
        (T::Variant(v), T::Enum { name, mut variants })
        | (T::Enum { name, mut variants }, T::Variant(v)) => {
            if !variants.contains(&v) {
                variants.push(v);
            }
            T::Enum { name, variants }
        }
        (T::Num(a), T::Num(b)) => T::Num(if a == b { a } else { Num::Decimal }),
        (T::Opt(a), b) => T::opt(unify(*a, b)),
        (a, T::Opt(b)) => T::opt(unify(a, *b)),
        (T::Money { cur, exact: e1 }, T::Money { exact: e2, .. }) => T::Money {
            cur,
            exact: e1 || e2,
        },
        (
            T::Price {
                cur,
                per,
                exact: e1,
            },
            T::Price { exact: e2, .. },
        ) => T::Price {
            cur,
            per,
            exact: e1 || e2,
        },
        (a, _) => a,
    }
}

/// The kind of a value, for assignments; None when the type says too little to decide.
/// The kind of an operand: the literal `0` is a number too (`0 * text` is no product).
fn operand_kind(t: &T) -> Option<&'static str> {
    match t {
        T::Zero => Some("number"),
        t => kind_of(t),
    }
}

fn kind_of(t: &T) -> Option<&'static str> {
    Some(match t.bare() {
        T::Money { .. } => "money",
        T::Price { .. } => "price",
        T::Qty { .. } => "quantity",
        T::Num(_) => "number",
        T::Text(_) => "text",
        T::Bool => "boolean",
        T::Date => "date",
        T::DateTime => "instant",
        T::Duration => "duration",
        T::DateRange => "date range",
        T::YearMonth => "month",
        T::Ent(_) => "record",
        T::Enum { .. } | T::Variant(_) => "choice",
        T::Coll { .. } => "collection",
        T::Tuple(_) => "tuple",
        T::Map(_) => "map",
        T::Json => "json",
        T::Role => "role",
        _ => return None,
    })
}

/// Two currencies known to differ: both written out (`Money<EUR>` and `Money<USD>`). A
/// currency read from the data (`Money<company.currency>`) is known when the program runs,
/// and the engine refuses there any operation, comparison or field that mixes two currencies.
/// The category a lookup names (`UomCategory.single(c => c.name == "Weight")`): the one
/// category among the known ones whose name it compares with.
fn named_category(e: &Expr, known: &HashSet<String>) -> Option<String> {
    fn walk(e: &Expr, on_category: &mut bool, names: &mut Vec<String>) {
        match &e.kind {
            ExprKind::Name(n) if n == "UomCategory" => *on_category = true,
            ExprKind::Lit(Lit::Str(s)) => names.push(s.clone()),
            _ => {}
        }
        e.for_each_child(&mut |c| walk(c, on_category, names));
    }
    let (mut on_category, mut names) = (false, Vec::new());
    walk(e, &mut on_category, &mut names);
    names.retain(|n| known.contains(n));
    match (on_category, names.as_slice()) {
        (true, [one]) => Some(one.clone()),
        _ => None,
    }
}

/// A declared type without its `?`.
fn bare_ty(t: &Ty) -> &Ty {
    match t {
        Ty::Optional(i) => bare_ty(i),
        t => t,
    }
}

fn currencies_may_differ(a: &Unit, b: &Unit) -> bool {
    matches!((a, b), (Unit::Const(x), Unit::Const(y)) if x != y)
}

/// Values of types that can be ordered with `<`, `>`.
fn orderable(a: &T, b: &T) -> bool {
    matches!(
        (a, b),
        (T::Date, T::Date)
            | (T::DateTime, T::DateTime)
            | (T::Date, T::DateTime)
            | (T::DateTime, T::Date)
            | (T::YearMonth, T::YearMonth)
            | (T::Text(_), T::Text(_))
            | (T::Duration, T::Duration)
            | (T::Num(_) | T::Zero, T::Num(_) | T::Zero)
            | (T::Tuple(_), T::Tuple(_))
    )
}
