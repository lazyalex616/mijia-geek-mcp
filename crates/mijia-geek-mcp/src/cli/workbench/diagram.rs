use super::*;
use mijia_rules::{
    layout::{self, Mode, Options},
    nodes::{WireIndex, links},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
    io::Write,
};

const FILE: Error = Error::Storage("expected a new local .svg, .png or .mmd file");
pub(super) struct Diagram {
    pub title: String,
    // label, caption, colour, x, y
    pub cards: Vec<(String, String, &'static str, f64, f64)>,
    pub connections: Vec<(usize, usize, String, bool)>,
    pub unresolved: usize,
}
fn plain(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Number(_) | Value::Bool(_) => v.to_string(),
        _ => String::new(),
    }
}
fn escape(s: &str, limit: usize) -> String {
    let mut text = s
        .chars()
        .filter(|c| !c.is_control() && !matches!(*c, '\u{fffe}' | '\u{ffff}'))
        .take(limit + 1)
        .collect::<String>();
    if text.chars().count() > limit {
        text.pop();
        text.push('…')
    }
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}
fn safe(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric() || " _-./".contains(*c))
        .take(64)
        .collect()
}
fn trace_ids(trace: &Value) -> BTreeSet<&str> {
    [
        &trace["timeline"],
        &trace["history"]["events"],
        &trace["after"]["timeline"],
        &trace["events"],
    ]
    .into_iter()
    .flat_map(|v| v.as_array().into_iter().flatten())
    .flat_map(|e| {
        ["node", "nodeId", "fromNode", "toNode"]
            .into_iter()
            .filter_map(|k| e[k].as_str())
    })
    .collect()
}
impl Diagram {
    pub fn rule(g: &Value, before: Option<&Value>, trace: Option<&Value>) -> Result<Self> {
        let raw = g["nodes"]
            .as_array()
            .filter(|a| !a.is_empty() && a.len() <= 512)
            .ok_or(BAD)?;
        let ix = WireIndex::new(raw);
        let old = before
            .and_then(|v| v["nodes"].as_array())
            .into_iter()
            .flatten()
            .map(|n| (plain(&n["id"]), n))
            .collect::<BTreeMap<_, _>>();
        let marks = trace_ids(trace.unwrap_or(&Value::Null));
        let ids = raw
            .iter()
            .enumerate()
            .map(|(i, n)| (plain(&n["id"]), i))
            .collect::<BTreeMap<_, _>>();
        let mut pic = Self {
            title: plain(&g["name"]),
            cards: vec![],
            connections: vec![],
            unresolved: 0,
        };
        if pic.title.is_empty() {
            pic.title = plain(&g["cfg"]["name"])
        }
        if pic.title.is_empty() {
            pic.title = "Rule preview".into()
        }
        let mut clean = raw.clone();
        for n in &mut clean {
            n["cfg"] = json!({"pos":{"width":630,"height":184}})
        }
        let arranged = layout::arrange(
            &clean,
            &Options {
                mode: Mode::Full,
                pinned: vec![],
            },
        )
        .map_err(|_| BAD)?;
        for (i, n) in raw.iter().enumerate() {
            let id = plain(&n["id"]);
            let typ = plain(&n["type"]);
            let p = &n["props"];
            let loc = &arranged.nodes[i]["cfg"]["pos"];
            let hit = marks.contains(id.as_str());
            let (flag, color) = match old.get(&id) {
                None if before.is_some() => ("+ ", "#16835b"),
                Some(prev)
                    if ["type", "inputs", "outputs", "props"]
                        .iter()
                        .any(|k| prev[*k] != n[*k]) =>
                {
                    ("~ ", "#b05a00")
                }
                _ if hit => ("", "#1266c9"),
                _ => ("", "#38485f"),
            };
            let prefix = if hit { "• " } else { "" };
            let details = [
                "did", "siid", "piid", "aiid", "eiid", "scope", "id", "operator", "v1", "v2",
                "value", "duration", "seconds", "time",
            ]
            .into_iter()
            .map(|k| plain(&p[k]))
            .filter(|v| !v.is_empty())
            .collect::<Vec<_>>()
            .join(" / ");
            pic.cards.push((
                format!("{prefix}{flag}{typ}  {id}"),
                details,
                color,
                loc["x"].as_f64().ok_or(BAD)? * 0.49,
                loc["y"].as_f64().ok_or(BAD)? * 0.49,
            ));
            for (port, wire) in links(n) {
                if let Some(dst) = ix.destination(wire)
                    && let Some(&j) = ids.get(dst)
                {
                    let traced = trace.is_some_and(|t| {
                        t["history"]["events"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .any(|e| {
                                e["fromNode"] == id && e["toNode"] == dst && e["fromPort"] == port
                            })
                    });
                    pic.connections.push((i, j, port.to_owned(), traced))
                } else {
                    pic.unresolved += 1
                }
            }
        }
        let mut y = pic.cards.iter().map(|n| n.4).fold(0., f64::max);
        for (id, n) in old {
            if !ids.contains_key(&id) {
                y += 114.;
                pic.cards.push((
                    format!("- {}  {id}", plain(&n["type"])),
                    "Removed".into(),
                    "#b63642",
                    48.,
                    y,
                ))
            }
        }
        Ok(pic)
    }
    fn mermaid(&self) -> String {
        let mut out = String::from("flowchart LR\n");
        for (i, (label, caption, color, _, _)) in self.cards.iter().enumerate() {
            let _ = writeln!(
                out,
                "  c{i}[\"{} · {}\"]\n  style c{i} stroke:{color},stroke-width:3px",
                safe(label),
                safe(caption)
            );
        }
        for (k, (i, j, label, hit)) in self.connections.iter().enumerate() {
            let _ = writeln!(out, "  c{i} -->|{}| c{j}", safe(label));
            if *hit {
                let _ = writeln!(out, "  linkStyle {k} stroke:#1266c9,stroke-width:3px");
            }
        }
        out
    }
    fn svg(&self) -> String {
        let w = self.cards.iter().map(|n| n.3 + 370.).fold(760., f64::max);
        let h = self.cards.iter().map(|n| n.4 + 215.).fold(270., f64::max);
        let mut out = format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}" viewBox="0 0 {w} {h}" font-family="Microsoft YaHei, Noto Sans CJK SC, DejaVu Sans, Arial, sans-serif">
<defs><marker id="arrow" markerWidth="8" markerHeight="8" refX="7" refY="3" orient="auto"><path d="M0 0L7 3L0 6Z" fill="#637c97"/></marker></defs>
<rect width="100%" height="100%" fill="#f2f6fa"/>
<text x="48" y="42" font-weight="bold" font-size="23" fill="#183456">{}</text>
<text x="48" y="68" font-size="14" fill="#465e78">MIJIA    /    {} cards   ·   {} links     |     + added    ~ changed    - removed    • trace     |     {} unresolved</text>"##,
            escape(&self.title, 33),
            self.cards.len(),
            self.connections.len(),
            self.unresolved
        );
        for (i, j, label, hit) in &self.connections {
            let (x, y) = (self.cards[*i].3 + 304., self.cards[*i].4 + 117.);
            let (u, v) = (self.cards[*j].3, self.cards[*j].4 + 117.);
            let d = ((u - x) * 0.5).max(44.);
            let (a, b) = (x + d, u - d);
            let color = if *hit { "#1266c9" } else { "#8fa6bd" };
            let path = if u <= x {
                let top = y.min(v) - 60.;
                format!("M{x} {y}Q{a} {y} {a} {top}H{b}Q{b} {v} {u} {v}")
            } else {
                format!("M{x} {y} C{a} {y} {b} {v} {u} {v}")
            };
            let _ = write!(
                out,
                r##"<path d="{path}" stroke="{color}" stroke-width="2" fill="none" marker-end="url(#arrow)"/><text x="{}" y="{}" fill="#385978" font-size="11">{}</text>"##,
                x + 2.,
                y - 6.,
                escape(label, 10)
            );
        }
        for (label, caption, color, x, y) in &self.cards {
            let _ = write!(
                out,
                r##"<g transform="translate({x} {})"><title>{} / {}</title>
<rect width="304" height="84" rx="12" fill="white" stroke="#cddbe7"/><rect width="6" height="60" x="1" y="12" rx="3" fill="{color}"/>
<text x="18" y="33" font-size="16" font-weight="bold" fill="{color}">{}</text><text x="18" y="61" font-size="13" fill="#465e78">{}</text></g>"##,
                y + 75.,
                escape(label, 128),
                escape(caption, 256),
                fit(label, 28),
                fit(caption, 36)
            );
        }
        out.push_str("</svg>");
        out
    }
    fn png(&self) -> Result<Vec<u8>> {
        use resvg::{tiny_skia, usvg};
        let mut opt = usvg::Options::default();
        opt.fontdb_mut().load_system_fonts();
        if opt.fontdb.faces().next().is_none() {
            return Err(Error::Unavailable(
                "install system fonts for PNG or use SVG",
            ));
        }
        let tree = usvg::Tree::from_str(&self.svg(), &opt).map_err(|_| FILE)?;
        let (w, h) = (tree.size().width(), tree.size().height());
        let scale = (4096. / w.max(h)).min(1.75);
        let mut bitmap =
            tiny_skia::Pixmap::new((w * scale).ceil() as u32, (h * scale).ceil() as u32)
                .ok_or(FILE)?;
        resvg::render(
            &tree,
            tiny_skia::Transform::from_scale(scale, scale),
            &mut bitmap.as_mut(),
        );
        bitmap.encode_png().map_err(|_| FILE)
    }
    pub fn save(&self, file: &str) -> Result<Value> {
        if self.cards.is_empty() || self.cards.len() > 2048 || self.connections.len() > 8192 {
            return Err(BAD);
        }
        let path = Path::new(file);
        let bytes = match path.extension().and_then(|e| e.to_str()) {
            Some("mmd" | "mermaid") => self.mermaid().into_bytes(),
            Some("svg") => self.svg().into_bytes(),
            Some("png") => self.png()?,
            _ => return Err(FILE),
        };
        let dir = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let mut temp = tempfile::NamedTempFile::new_in(dir).map_err(|_| FILE)?;
        temp.write_all(&bytes)
            .and_then(|()| temp.as_file().sync_all())
            .map_err(|_| FILE)?;
        temp.persist_noclobber(path).map_err(|_| FILE)?;
        Ok(
            json!({"path":file,"cards":self.cards.len(),"links":self.connections.len(),"unresolved":self.unresolved,"bytes":bytes.len(),"execute":false}),
        )
    }
}
fn fit(s: &str, mut width: usize) -> String {
    let mut label = String::new();
    for c in s.chars() {
        let size = if c.is_ascii() { 1 } else { 2 };
        if width < size {
            label.push('…');
            break;
        }
        width -= size;
        label.push(c)
    }
    escape(&label, 48)
}
#[test]
fn private_and_escaped() {
    let g = json!({"name":"<&","nodes":[{"id":"a","type":"onLoad","outputs":{"go":["b.run"]}},{"id":"b","type":"delay","props":{"value":"<script>"}}]});
    let d = Diagram::rule(&g, None, Some(&json!({"timeline":[{"node":"a"}]}))).unwrap();
    assert!(d.svg().contains("&lt;script&gt;"));
    assert!(d.svg().contains("• onLoad"));
    assert!(!d.mermaid().contains("<script"));
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("test.svg");
    let file = path.to_str().unwrap();
    assert_eq!(d.save(file).unwrap()["links"], 1);
    assert!(d.save(file).is_err());
}
