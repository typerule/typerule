//! The diagrams of the code in the editor (typerule_analysis::graphs): a lens "Diagram" above
//! every entity, flow and action, and the request `typerule/graph` that draws one (the editor
//! shows its SVG beside the code; its boxes go to the code on a click).

/// The subjects of the lenses of a file: (line, kind, subject), lines from 0.
pub fn lenses(text: &str) -> Vec<(u32, &'static str, String)> {
    let mut out = Vec::new();
    let mut entity: Option<String> = None;
    for (n, line) in text.lines().enumerate() {
        let word = |prefix: &str| -> Option<String> {
            let rest = line.strip_prefix(prefix)?;
            let name: String = rest
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect();
            (!name.is_empty()).then_some(name)
        };
        if line.trim().is_empty() || line.starts_with('#') {
            continue;
        }
        if !line.starts_with(' ') && !line.starts_with('\t') {
            entity = word("entity ").or_else(|| word("extend "));
            if let Some(e) = &entity {
                if line.starts_with("entity ") {
                    out.push((n as u32, "rules", e.clone()));
                }
            }
            continue;
        }
        let Some(e) = &entity else { continue };
        let t = line.trim_start();
        let shallow = line.len() - t.len() <= 4;
        if !shallow {
            continue;
        }
        if let Some(f) = t.strip_prefix("flow ").and_then(|r| r.split(':').next()) {
            out.push((n as u32, "flow", format!("{e}.{}", f.trim())));
        } else if let Some(a) = t.strip_prefix("action ") {
            let name: String = a
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect();
            if !name.is_empty() {
                out.push((n as u32, "effects", format!("{e}.{name}")));
            }
        }
    }
    out
}

/// The title of a lens.
pub fn title(kind: &str) -> &'static str {
    match kind {
        "flow" => "Diagram: the flow",
        "effects" => "Diagram: what happens",
        _ => "Diagram: the rules",
    }
}
