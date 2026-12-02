//! A graph drawn: as SVG, by a layered layout of its own (the same image wherever it is shown),
//! or as Mermaid text to paste into a document.
//!
//! The layout: the edges that close a cycle are turned around, every box goes in the column of
//! its longest path from a box nothing points to, the boxes of a column are ordered by the mean
//! position of their neighbours (a few sweeps each way), and the edges are curves from the right
//! side of a box to the left side of the next; one that goes back is drawn below.

use super::{Edge, Graph, Node};
use std::collections::HashMap;

/// Text added to a string (a `String` takes any text: nothing can fail).
fn put(s: &mut String, args: std::fmt::Arguments) {
    s.push_str(&args.to_string());
}

fn putln(s: &mut String, args: std::fmt::Arguments) {
    put(s, args);
    s.push('\n');
}

const FONT: f64 = 12.0;
/// The width of a character of the font, on average: enough for the boxes to fit their text.
const CHAR: f64 = 6.9;
const PAD_X: f64 = 12.0;
const LINE: f64 = 16.0;
const GAP_X: f64 = 64.0;
const GAP_Y: f64 = 22.0;
const MARGIN: f64 = 16.0;

/// The colours of each kind of box, light and dark.
const KINDS: &[(&str, &str, &str)] = &[
    ("start", "#334155", "#cbd5e1"),
    ("state", "#dbeafe", "#1e3a5f"),
    ("final", "#e2e8f0", "#334155"),
    ("action", "#dcfce7", "#14532d"),
    ("reaction", "#fef3c7", "#713f12"),
    ("outcome", "#fde68a", "#78350f"),
    ("event", "#ede9fe", "#3b0764"),
    ("delivery", "#e0e7ff", "#312e81"),
    ("writes", "#f1f5f9", "#1e293b"),
    ("entity", "#dbeafe", "#1e3a5f"),
    ("field", "#f1f5f9", "#1e293b"),
    ("formula", "#e0f2fe", "#0c4a6e"),
    ("ledger", "#ede9fe", "#3b0764"),
    ("metric", "#fae8ff", "#581c87"),
    ("check", "#fee2e2", "#7f1d1d"),
    ("warn", "#ffedd5", "#7c2d12"),
    ("rule", "#fef9c3", "#713f12"),
];

#[derive(Clone, Copy, Default)]
struct Placed {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn width(text: &str) -> f64 {
    text.chars().count() as f64 * CHAR
}

/// The label of an edge as drawn: short, the whole of it in its tooltip.
fn cut(label: &str) -> String {
    const MAX: usize = 30;
    if label.chars().count() <= MAX {
        return label.to_string();
    }
    format!("{}…", label.chars().take(MAX - 1).collect::<String>())
}

/// The layout: every box and every bend of a long edge (an item), its column, the order of the
/// items in each column, the items each edge goes through, and the edges turned around.
struct Layout {
    /// the column of each item: the boxes first (as `g.nodes`), then the bends
    layer: Vec<usize>,
    /// the size of each item (a bend has no width)
    size: Vec<(f64, f64)>,
    order: Vec<Vec<usize>>,
    /// for each edge, the items from its box to its box (bends between them)
    chain: Vec<Vec<usize>>,
    back: Vec<bool>,
}

fn layout(g: &Graph) -> Layout {
    let n = g.nodes.len();
    let index: HashMap<&str, usize> = g
        .nodes
        .iter()
        .enumerate()
        .map(|(i, x)| (x.id.as_str(), i))
        .collect();
    let ends: Vec<(usize, usize)> = g
        .edges
        .iter()
        .map(|e| (index[e.from.as_str()], index[e.to.as_str()]))
        .collect();
    // depth-first from the boxes in order: an edge to a box still on the path closes a cycle
    let mut out: Vec<Vec<usize>> = vec![Vec::new(); n];
    for (k, (a, _)) in ends.iter().enumerate() {
        out[*a].push(k);
    }
    let mut back = vec![false; ends.len()];
    let mut state = vec![0u8; n];
    for root in 0..n {
        if state[root] != 0 {
            continue;
        }
        let mut stack: Vec<(usize, usize)> = vec![(root, 0)];
        state[root] = 1;
        while let Some((v, i)) = stack.pop() {
            if i < out[v].len() {
                stack.push((v, i + 1));
                let k = out[v][i];
                let w = ends[k].1;
                match state[w] {
                    0 => {
                        state[w] = 1;
                        stack.push((w, 0));
                    }
                    1 => back[k] = true,
                    _ => {}
                }
            } else {
                state[v] = 2;
            }
        }
    }
    // the longest path from a source, over the edges kept
    let mut layer = vec![0usize; n];
    for _ in 0..n {
        let mut changed = false;
        for (k, (a, b)) in ends.iter().enumerate() {
            if back[k] || a == b {
                continue;
            }
            if layer[*b] < layer[*a] + 1 {
                layer[*b] = layer[*a] + 1;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    let mut size: Vec<(f64, f64)> = g.nodes.iter().map(box_size).collect();
    // a bend in every column a forward edge crosses
    let mut chain: Vec<Vec<usize>> = Vec::new();
    for (k, (a, b)) in ends.iter().enumerate() {
        let mut c = vec![*a];
        if !back[k] && layer[*b] > layer[*a] + 1 {
            for l in layer[*a] + 1..layer[*b] {
                layer.push(l);
                size.push((0.0, 8.0));
                c.push(layer.len() - 1);
            }
        }
        c.push(*b);
        chain.push(c);
    }
    let columns = layer.iter().max().map_or(0, |m| m + 1);
    let mut order: Vec<Vec<usize>> = vec![Vec::new(); columns];
    for (i, l) in layer.iter().enumerate() {
        order[*l].push(i);
    }
    // the segments between neighbouring columns
    let segments: Vec<(usize, usize)> = chain
        .iter()
        .zip(&back)
        .filter(|(_, b)| !**b)
        .flat_map(|(c, _)| c.windows(2).map(|w| (w[0], w[1])).collect::<Vec<_>>())
        .collect();
    // barycentres: down, up, down, up, down
    for sweep in 0..5 {
        let down = sweep % 2 == 0;
        let cols: Vec<usize> = if down {
            (1..columns).collect()
        } else {
            (0..columns.saturating_sub(1)).rev().collect()
        };
        for c in cols {
            let pos: HashMap<usize, usize> = order[if down { c - 1 } else { c + 1 }]
                .iter()
                .enumerate()
                .map(|(p, v)| (*v, p))
                .collect();
            let mut keyed: Vec<(f64, usize, usize)> = order[c]
                .iter()
                .enumerate()
                .map(|(p, v)| {
                    let near: Vec<usize> = segments
                        .iter()
                        .filter_map(|(a, b)| {
                            if b == v {
                                pos.get(a).copied()
                            } else if a == v {
                                pos.get(b).copied()
                            } else {
                                None
                            }
                        })
                        .collect();
                    let key = if near.is_empty() {
                        p as f64
                    } else {
                        near.iter().sum::<usize>() as f64 / near.len() as f64
                    };
                    (key, p, *v)
                })
                .collect();
            keyed.sort_by(|x, y| x.0.total_cmp(&y.0).then(x.1.cmp(&y.1)));
            order[c] = keyed.into_iter().map(|k| k.2).collect();
        }
    }
    Layout {
        layer,
        size,
        order,
        chain,
        back,
    }
}

fn box_size(n: &Node) -> (f64, f64) {
    if n.kind == "start" {
        return (14.0, 14.0);
    }
    let lines = 1 + usize::from(n.note.is_some());
    let w = width(&n.label).max(n.note.as_deref().map_or(0.0, |t| width(t) * 0.92));
    (w + 2.0 * PAD_X, lines as f64 * LINE + 14.0)
}

/// The colours of an image: light, dark, or as the page is (`prefers-color-scheme`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Theme {
    Auto,
    Light,
    Dark,
}

impl Theme {
    pub fn named(name: &str) -> Theme {
        match name {
            "light" => Theme::Light,
            "dark" => Theme::Dark,
            _ => Theme::Auto,
        }
    }
}

/// The rules of the colours, light or dark.
fn colours(dark: bool) -> String {
    let (ink, muted, line, bg) = if dark {
        ("#e2e8f0", "#94a3b8", "#94a3b8", "#0f172a")
    } else {
        ("#0f172a", "#475569", "#64748b", "#ffffff")
    };
    let mut s = format!(
        ".trg text{{fill:{ink}}}.trg .note{{fill:{muted}}}.trg .edge,.trg .box{{stroke:{line}}}.trg .arrow{{fill:{line}}}.trg .lbl{{fill:{bg}}}"
    );
    for (k, light, night) in KINDS {
        put(
            &mut s,
            format_args!(".trg .k-{k}{{fill:{}}}", if dark { night } else { light }),
        );
    }
    s
}

/// The graph as an SVG image, sized to its content; light or dark as the page is.
pub fn svg(g: &Graph) -> String {
    svg_with(g, Theme::Auto)
}

/// The graph as an SVG image in the colours of `theme`.
pub fn svg_with(g: &Graph, theme: Theme) -> String {
    let lay = layout(g);
    let columns = lay.order.len();
    // the labels shown: one per target and text (`cancel()` from three states, written once)
    let mut shown: Vec<Option<String>> = Vec::new();
    for (k, e) in g.edges.iter().enumerate() {
        let twin = g.edges[..k]
            .iter()
            .any(|x| x.to == e.to && x.label == e.label);
        shown.push(if twin {
            None
        } else {
            e.label.as_deref().map(cut)
        });
    }
    let col_w: Vec<f64> = lay
        .order
        .iter()
        .map(|c| c.iter().map(|i| lay.size[*i].0).fold(0.0, f64::max))
        .collect();
    // the gap after a column fits the labels of the edges that leave it
    let gap: Vec<f64> = (0..columns)
        .map(|c| {
            lay.chain
                .iter()
                .zip(&shown)
                .zip(&lay.back)
                .filter(|((ch, _), b)| !**b && lay.layer[ch[0]] == c)
                .filter_map(|((_, l), _)| l.as_deref().map(|l| width(l) * 0.92 + 24.0))
                .fold(GAP_X, f64::max)
        })
        .collect();
    let col_h: Vec<f64> = lay
        .order
        .iter()
        .map(|c| {
            c.iter().map(|i| lay.size[*i].1).sum::<f64>() + GAP_Y * c.len().saturating_sub(1) as f64
        })
        .collect();
    let height = col_h.iter().copied().fold(0.0, f64::max);
    let mut placed: Vec<Placed> = vec![Placed::default(); lay.layer.len()];
    let mut x = MARGIN;
    for (c, col) in lay.order.iter().enumerate() {
        let mut y = MARGIN + (height - col_h[c]) / 2.0;
        for i in col {
            let (w, h) = lay.size[*i];
            placed[*i] = Placed {
                x: x + (col_w[c] - w) / 2.0,
                y,
                w,
                h,
            };
            y += h + GAP_Y;
        }
        x += col_w[c] + gap[c];
    }
    // room below for the edges that go back
    let below = if lay.back.iter().any(|b| *b) {
        40.0
    } else {
        0.0
    };
    let total_w = (x - gap.last().copied().unwrap_or(GAP_X) + MARGIN).max(2.0 * MARGIN); // fallback: no column, an empty image
    let total_h = height + 2.0 * MARGIN + below;

    let mut s = String::new();
    put(
        &mut s,
        format_args!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {total_w:.0} {total_h:.0}" width="{total_w:.0}" height="{total_h:.0}" font-family="ui-sans-serif, system-ui, -apple-system, Segoe UI, sans-serif" font-size="{FONT}" class="trg" role="img" aria-label="{}">"#,
            esc(&g.title)
        ),
    );
    // plain colours (every viewer reads them), every rule under `.trg` so that the image can be
    // put inside a page without touching it
    s.push_str("<style>");
    match theme {
        Theme::Light => s.push_str(&colours(false)),
        Theme::Dark => s.push_str(&colours(true)),
        Theme::Auto => {
            s.push_str(&colours(false));
            s.push_str("@media (prefers-color-scheme: dark){");
            s.push_str(&colours(true));
            s.push('}');
        }
    }
    s.push_str(".trg .note{font-size:11px}.trg .edge{fill:none;stroke-width:1.3}.trg .dashed{stroke-dasharray:4 3}.trg .box{stroke-width:.8}.trg .lbl{opacity:.92}.trg [data-at]{cursor:pointer}");
    s.push_str("</style>");
    s.push_str(r#"<defs><marker id="trg-arr" viewBox="0 0 10 10" refX="9" refY="5" markerWidth="7" markerHeight="7" orient="auto-start-reverse"><path d="M0,0L10,5L0,10z" class="arrow"/></marker></defs>"#);

    // edges under the boxes
    let mut labels = String::new();
    for (k, e) in g.edges.iter().enumerate() {
        let ch = &lay.chain[k];
        let (a, b) = (placed[ch[0]], placed[ch[ch.len() - 1]]);
        let forward = lay.layer[ch[ch.len() - 1]] > lay.layer[ch[0]] && !lay.back[k];
        let (path, mx, my) = if forward {
            // through the bends, each piece leaving and arriving level
            let mut pts: Vec<(f64, f64)> = vec![(a.x + a.w, a.y + a.h / 2.0)];
            for i in &ch[1..ch.len() - 1] {
                let p = placed[*i];
                pts.push((p.x, p.y + p.h / 2.0));
            }
            pts.push((b.x, b.y + b.h / 2.0));
            let mut d = format!("M{:.1},{:.1}", pts[0].0, pts[0].1);
            for w in pts.windows(2) {
                let ((x1, y1), (x2, y2)) = (w[0], w[1]);
                let dx = (x2 - x1) / 2.0;
                put(
                    &mut d,
                    format_args!(
                        "C{:.1},{y1:.1} {:.1},{y2:.1} {x2:.1},{y2:.1}",
                        x1 + dx,
                        x2 - dx
                    ),
                );
            }
            // the label on the first piece, three quarters along it: where the edges that
            // leave one box have parted
            let ((x1, y1), (x2, y2)) = (pts[0], pts[1]);
            let t: f64 = 0.7;
            let u = 1.0 - t;
            let lx = x1 + (x2 - x1) * (3.0 * u * t * t * 0.5 + 3.0 * u * u * t * 0.5 + t * t * t);
            let ly = y1 * (u * u * u + 3.0 * u * u * t) + y2 * (3.0 * u * t * t + t * t * t);
            (d, lx, ly)
        } else if ch[0] == ch[ch.len() - 1] {
            // to itself: a loop above the box
            let (x1, y1) = (a.x + a.w * 0.65, a.y);
            let (x2, y2) = (a.x + a.w * 0.35, a.y);
            (
                format!(
                    "M{x1:.1},{y1:.1}C{:.1},{:.1} {:.1},{:.1} {x2:.1},{y2:.1}",
                    x1 + 10.0,
                    y1 - 28.0,
                    x2 - 10.0,
                    y2 - 28.0
                ),
                a.x + a.w / 2.0,
                a.y - 24.0,
            )
        } else {
            // back, or within a column: below the boxes
            let (x1, y1) = (a.x + a.w / 2.0, a.y + a.h);
            let (x2, y2) = (b.x + b.w / 2.0, b.y + b.h);
            let low = y1.max(y2) + 30.0;
            (
                format!("M{x1:.1},{y1:.1}C{x1:.1},{low:.1} {x2:.1},{low:.1} {x2:.1},{y2:.1}"),
                (x1 + x2) / 2.0,
                low - 8.0,
            )
        };
        let dashed = matches!(
            e.kind,
            "automatic" | "wait" | "outcome" | "reads" | "writes" | "enters"
        );
        let tip = e
            .label
            .as_deref()
            .map_or_else(String::new, |l| format!("<title>{}</title>", esc(l)));
        put(
            &mut s,
            format_args!(
                r#"<path class="edge{}" d="{path}" marker-end="url(#trg-arr)">{tip}</path>"#,
                if dashed { " dashed" } else { "" }
            ),
        );
        if let Some(l) = &shown[k] {
            let w = width(l) * 0.92 + 8.0;
            put(
                &mut labels,
                format_args!(
                    r#"<g>{tip}<rect class="lbl" x="{:.1}" y="{:.1}" width="{w:.1}" height="15" rx="3"/><text class="note" x="{mx:.1}" y="{:.1}" text-anchor="middle">{}</text></g>"#,
                    mx - w / 2.0,
                    my - 11.0,
                    my,
                    esc(l)
                ),
            );
        }
    }
    // boxes
    for (n, p) in g.nodes.iter().zip(&placed) {
        put(
            &mut s,
            format_args!(
                r#"<g data-id="{}"{}>"#,
                esc(&n.id),
                n.at.as_deref()
                    .map_or_else(String::new, |a| format!(r#" data-at="{}""#, esc(a)))
            ),
        );
        if let Some(a) = &n.at {
            put(&mut s, format_args!("<title>{}</title>", esc(a)));
        }
        let rx = match n.kind {
            "start" => p.w / 2.0,
            "state" | "final" => p.h / 2.0,
            "event" | "delivery" => 2.0,
            _ => 6.0,
        };
        put(
            &mut s,
            format_args!(
                r#"<rect class="box k-{}" x="{:.1}" y="{:.1}" width="{:.1}" height="{:.1}" rx="{rx:.1}"{}/>"#,
                n.kind,
                p.x,
                p.y,
                p.w,
                p.h,
                if n.kind == "final" {
                    r#" stroke-width="2""#
                } else {
                    ""
                }
            ),
        );
        if n.kind != "start" {
            let cx = p.x + p.w / 2.0;
            let top = p.y + 7.0 + FONT;
            put(
                &mut s,
                format_args!(
                    r#"<text x="{cx:.1}" y="{top:.1}" text-anchor="middle" font-weight="600">{}</text>"#,
                    esc(&n.label)
                ),
            );
            if let Some(note) = &n.note {
                put(
                    &mut s,
                    format_args!(
                        r#"<text class="note" x="{cx:.1}" y="{:.1}" text-anchor="middle">{}</text>"#,
                        top + LINE,
                        esc(note)
                    ),
                );
            }
        }
        s.push_str("</g>");
    }
    s.push_str(&labels);
    s.push_str("</svg>");
    s
}

/// The graph as Mermaid (`flowchart LR`), to paste into a document or a pull request.
pub fn mermaid(g: &Graph) -> String {
    let ids: HashMap<&str, String> = g
        .nodes
        .iter()
        .enumerate()
        .map(|(i, n)| (n.id.as_str(), format!("n{i}")))
        .collect();
    let text = |n: &Node| {
        let t = match &n.note {
            Some(note) => format!("{}<br/><small>{}</small>", n.label, note),
            None => n.label.clone(),
        };
        t.replace('"', "#quot;")
    };
    let mut s = format!("%% {}\nflowchart LR\n", g.title);
    for n in &g.nodes {
        let id = &ids[n.id.as_str()];
        let t = text(n);
        let line = match n.kind {
            "start" => format!("  {id}(( ))"),
            "state" => format!("  {id}([\"{t}\"])"),
            "final" => format!("  {id}((\"{t}\"))"),
            "reaction" | "outcome" => format!("  {id}{{{{\"{t}\"}}}}"),
            "event" => format!("  {id}>\"{t}\"]"),
            "delivery" => format!("  {id}[/\"{t}\"/]"),
            "check" | "warn" | "rule" => format!("  {id}{{\"{t}\"}}"),
            "field" | "writes" => format!("  {id}[(\"{t}\")]"),
            _ => format!("  {id}[\"{t}\"]"),
        };
        s.push_str(&line);
        s.push('\n');
    }
    for Edge {
        from,
        to,
        label,
        kind,
    } in &g.edges
    {
        let arrow = if matches!(
            *kind,
            "automatic" | "wait" | "outcome" | "reads" | "writes" | "enters"
        ) {
            "-.->"
        } else {
            "-->"
        };
        match label {
            Some(l) => {
                putln(
                    &mut s,
                    format_args!(
                        "  {} {arrow}|\"{}\"| {}",
                        ids[from.as_str()],
                        l.replace('"', "#quot;"),
                        ids[to.as_str()]
                    ),
                );
            }
            None => {
                putln(
                    &mut s,
                    format_args!("  {} {arrow} {}", ids[from.as_str()], ids[to.as_str()]),
                );
                // fallback: writing to a String cannot fail
            }
        }
    }
    for o in &g.omitted {
        putln(&mut s, format_args!("%% left out: {o}"));
    }
    s
}
