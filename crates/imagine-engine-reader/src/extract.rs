//! Extraction d'article lisible à partir de HTML (html5ever + rcdom).

use std::mem;

use html5ever::parse_document;
use html5ever::tendril::TendrilSink;
use imagine_engine::{ReaderBlock, ReaderDocument};
use markup5ever_rcdom::{Handle, NodeData, RcDom};
use url::Url;

const SKIP: &[&str] = &[
    "script", "style", "noscript", "svg", "iframe", "nav", "footer", "aside", "form", "button",
    "template", "head",
];

#[derive(Clone, Copy)]
enum Kind {
    Paragraph,
    ListItem,
    Quote,
}

impl Kind {
    fn make(self, text: String) -> ReaderBlock {
        match self {
            Kind::Paragraph => ReaderBlock::Paragraph(text),
            Kind::ListItem => ReaderBlock::ListItem(text),
            Kind::Quote => ReaderBlock::Quote(text),
        }
    }
}

struct Ctx {
    base: Option<Url>,
    blocks: Vec<ReaderBlock>,
    buf: String,
    links: Vec<(String, String)>,
    kind: Kind,
    /// > 0 : les blocs imbriqués (p, h*) sont traités comme du texte en ligne.
    inline_depth: u32,
}

fn tag(node: &Handle) -> Option<String> {
    match &node.data {
        NodeData::Element { name, .. } => Some(name.local.to_string()),
        _ => None,
    }
}

fn attr(node: &Handle, key: &str) -> Option<String> {
    match &node.data {
        NodeData::Element { attrs, .. } => attrs
            .borrow()
            .iter()
            .find(|a| &*a.name.local == key)
            .map(|a| a.value.to_string()),
        _ => None,
    }
}

fn normalize(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn find(node: &Handle, name: &str) -> Option<Handle> {
    if tag(node).as_deref() == Some(name) {
        return Some(node.clone());
    }
    node.children.borrow().iter().find_map(|c| find(c, name))
}

fn raw_text(node: &Handle, out: &mut String) {
    match &node.data {
        NodeData::Text { contents } => out.push_str(&contents.borrow()),
        _ => {
            if tag(node).is_some_and(|t| SKIP.contains(&t.as_str()) && t != "head") {
                return;
            }
            for c in node.children.borrow().iter() {
                raw_text(c, out);
            }
        }
    }
}

fn find_meta_author(node: &Handle) -> Option<String> {
    if tag(node).as_deref() == Some("meta")
        && attr(node, "name").is_some_and(|n| n.eq_ignore_ascii_case("author"))
    {
        let v = normalize(&attr(node, "content")?);
        if !v.is_empty() {
            return Some(v);
        }
    }
    node.children.borrow().iter().find_map(find_meta_author)
}

impl Ctx {
    fn push_block(&mut self, b: ReaderBlock) {
        if self.blocks.last() != Some(&b) {
            self.blocks.push(b);
        }
    }

    fn flush_with(&mut self, kind: Kind) {
        let text = normalize(&mem::take(&mut self.buf));
        if !text.is_empty() {
            self.push_block(kind.make(text));
        }
        self.flush_links();
    }

    fn flush(&mut self) {
        self.flush_with(self.kind);
    }

    fn flush_links(&mut self) {
        for (text, href) in mem::take(&mut self.links) {
            self.push_block(ReaderBlock::Link { text, href });
        }
    }

    fn resolve(&self, href: &str) -> Option<String> {
        let href = href.trim();
        if href.is_empty()
            || href.starts_with('#')
            || href.to_ascii_lowercase().starts_with("javascript:")
        {
            return None;
        }
        let url = match &self.base {
            Some(b) => b.join(href).ok()?,
            None => Url::parse(href).ok()?,
        };
        matches!(url.scheme(), "http" | "https").then(|| url.to_string())
    }

    fn walk_children(&mut self, node: &Handle) {
        for c in node.children.borrow().iter() {
            self.walk(c);
        }
    }

    fn block(&mut self, node: &Handle, kind: Kind) {
        self.flush();
        let prev = mem::replace(&mut self.kind, kind);
        self.inline_depth += 1;
        self.walk_children(node);
        self.inline_depth -= 1;
        self.flush_with(kind);
        self.kind = prev;
    }

    fn walk(&mut self, node: &Handle) {
        match &node.data {
            NodeData::Text { contents } => self.buf.push_str(&contents.borrow()),
            NodeData::Element { .. } => {
                let Some(name) = tag(node) else { return };
                let name = name.as_str();
                if SKIP.contains(&name) {
                    return;
                }
                match name {
                    "h1" | "h2" | "h3" | "h4" | "h5" | "h6" if self.inline_depth == 0 => {
                        self.flush();
                        self.walk_children(node);
                        let text = normalize(&mem::take(&mut self.buf));
                        if !text.is_empty() {
                            let level = name.as_bytes()[1] - b'0';
                            self.push_block(ReaderBlock::Heading { level, text });
                        }
                        self.flush_links();
                    }
                    "p" if self.inline_depth == 0 => self.block(node, Kind::Paragraph),
                    "p" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "br" => {
                        self.buf.push(' ');
                        self.walk_children(node);
                        self.buf.push(' ');
                    }
                    "blockquote" => self.block(node, Kind::Quote),
                    "li" => self.block(node, Kind::ListItem),
                    "pre" => {
                        self.flush();
                        let mut raw = String::new();
                        raw_text(node, &mut raw);
                        let code = raw.trim_matches('\n').trim_end().to_string();
                        if !code.trim().is_empty() {
                            self.push_block(ReaderBlock::CodeBlock(code));
                        }
                    }
                    "a" => {
                        let start = self.buf.len();
                        self.walk_children(node);
                        let text = normalize(&self.buf[start..]);
                        if let Some(href) = attr(node, "href").and_then(|h| self.resolve(&h)) {
                            let text = if text.is_empty() { href.clone() } else { text };
                            if !self.links.iter().any(|(_, h)| *h == href) {
                                self.links.push((text, href));
                            }
                        }
                    }
                    "div" | "section" | "ul" | "ol" | "table" | "tr" | "figure" | "header"
                    | "main" | "article" | "dl" | "dt" | "dd" => {
                        if self.inline_depth == 0 {
                            self.flush();
                        } else {
                            self.buf.push(' ');
                        }
                        self.walk_children(node);
                        if self.inline_depth == 0 {
                            self.flush();
                        } else {
                            self.buf.push(' ');
                        }
                    }
                    _ => self.walk_children(node),
                }
            }
            _ => self.walk_children(node),
        }
    }
}

fn block_text(b: &ReaderBlock) -> Option<&str> {
    match b {
        ReaderBlock::Heading { text, .. } => Some(text),
        ReaderBlock::Paragraph(t)
        | ReaderBlock::Quote(t)
        | ReaderBlock::CodeBlock(t)
        | ReaderBlock::ListItem(t) => Some(t),
        ReaderBlock::Link { .. } => None,
    }
}

fn block_bytes(b: &ReaderBlock) -> usize {
    mem::size_of::<ReaderBlock>()
        + match b {
            ReaderBlock::Link { text, href } => text.len() + href.len(),
            other => block_text(other).map_or(0, str::len),
        }
}

/// Extrait un document lisible depuis du HTML brut.
pub fn extract_reader_document(base_url: &str, html: &str) -> ReaderDocument {
    let dom = parse_document(RcDom::default(), Default::default())
        .from_utf8()
        .read_from(&mut html.as_bytes())
        .unwrap_or_default();
    let doc = &dom.document;

    let body = find(doc, "body");
    let root = find(doc, "article")
        .or_else(|| find(doc, "main"))
        .or_else(|| body.clone())
        .unwrap_or_else(|| doc.clone());

    let mut ctx = Ctx {
        base: Url::parse(base_url).ok(),
        blocks: Vec::new(),
        buf: String::new(),
        links: Vec::new(),
        kind: Kind::Paragraph,
        inline_depth: 0,
    };
    ctx.walk(&root);
    ctx.flush();
    let blocks = ctx.blocks;

    let mut title = find(doc, "title")
        .map(|t| {
            let mut s = String::new();
            raw_text(&t, &mut s);
            normalize(&s)
        })
        .unwrap_or_default();
    if title.is_empty() {
        title = blocks
            .iter()
            .find_map(|b| match b {
                ReaderBlock::Heading { level: 1, text } => Some(text.clone()),
                _ => None,
            })
            .unwrap_or_default();
    }
    let byline = find_meta_author(doc);

    let word_count = blocks
        .iter()
        .filter_map(block_text)
        .map(|t| t.split_whitespace().count())
        .sum();
    let estimated_bytes = base_url.len()
        + title.len()
        + byline.as_ref().map_or(0, String::len)
        + blocks.iter().map(block_bytes).sum::<usize>();

    ReaderDocument {
        url: base_url.to_string(),
        title,
        byline,
        blocks,
        word_count,
        estimated_bytes,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HTML: &str = r#"<html><head><title> Mon  Titre </title>
<meta name="author" content="Ada Lovelace"><script>var x=1;</script></head>
<body><nav><a href="/menu">Menu</a></nav><p>Hors article</p>
<article><h1>Grand titre</h1><script>evil()</script>
<p>Un   paragraphe avec <a href="/page/2">un lien</a>.</p>
<h2>Sous-titre</h2><blockquote><p>Citation</p></blockquote>
<pre><code>fn main() {
    println!("hi");
}</code></pre>
<ul><li>Un</li><li>Deux</li></ul>
<footer>pied</footer></article></body></html>"#;

    #[test]
    fn extracts_article() {
        let d = extract_reader_document("https://ex.com/a/b", HTML);
        assert_eq!(d.title, "Mon Titre");
        assert_eq!(d.byline.as_deref(), Some("Ada Lovelace"));
        let b = &d.blocks;
        assert!(b.contains(&ReaderBlock::Heading {
            level: 1,
            text: "Grand titre".into()
        }));
        assert!(b.contains(&ReaderBlock::Heading {
            level: 2,
            text: "Sous-titre".into()
        }));
        assert!(b.contains(&ReaderBlock::Paragraph(
            "Un paragraphe avec un lien.".into()
        )));
        assert!(b.contains(&ReaderBlock::Quote("Citation".into())));
        assert!(b.contains(&ReaderBlock::CodeBlock(
            "fn main() {\n    println!(\"hi\");\n}".into()
        )));
        assert!(b.contains(&ReaderBlock::ListItem("Un".into())));
        assert!(b.contains(&ReaderBlock::ListItem("Deux".into())));
        assert!(b.contains(&ReaderBlock::Link {
            text: "un lien".into(),
            href: "https://ex.com/page/2".into()
        }));
        let all = format!("{b:?}");
        for noise in ["evil", "Menu", "Hors article", "pied", "var x"] {
            assert!(!all.contains(noise), "{noise} présent");
        }
        assert!(d.word_count >= 10);
        assert!(d.estimated_bytes > HTML.len() / 4);
    }

    #[test]
    fn falls_back_to_main_then_body() {
        let d = extract_reader_document(
            "https://e.com/",
            "<body><p>a</p><main><p>b</p></main></body>",
        );
        assert_eq!(d.blocks, vec![ReaderBlock::Paragraph("b".into())]);
        let d =
            extract_reader_document("https://e.com/", "<body><h1>T</h1><p>x</p><p>x</p></body>");
        assert_eq!(d.title, "T");
        assert_eq!(d.blocks.len(), 2); // doublon consécutif supprimé
    }
}
