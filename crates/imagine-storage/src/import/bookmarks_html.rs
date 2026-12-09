//! Lecture des listes de favoris Netscape, dont les balises DT et DD ferment implicitement.

use imagine_core::{ImportReport, OTHER_BOOKMARKS_FOLDER_ID};

use super::{
    empty_report, get_or_create_bookmark_folder, insert_imported_bookmark, is_web_bookmark, now_ms,
};
use crate::{Storage, StorageResult};
use rusqlite::{Transaction, TransactionBehavior};

enum Entry {
    Folder,
    Bookmark(String),
}

fn decode_entities(mut text: &str, decoded: &mut String) {
    while let Some((prefix, entity)) = text.split_once('&') {
        decoded.push_str(prefix);
        if let Some(end) = entity.bytes().take(17).position(|byte| byte == b';') {
            let name = &entity[..end];
            let character = match name {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                "nbsp" => Some('\u{a0}'),
                _ => name.strip_prefix('#').and_then(|number| {
                    if let Some(hex) = number.strip_prefix(['x', 'X']) {
                        u32::from_str_radix(hex, 16).ok()
                    } else {
                        number.parse().ok()
                    }
                    .and_then(char::from_u32)
                }),
            };
            if let Some(character) = character {
                decoded.push(character);
                text = &entity[end + 1..];
                continue;
            }
        }
        decoded.push('&');
        text = entity;
    }
    decoded.push_str(text);
}

fn tag_end(tag: &str) -> Option<usize> {
    let mut quote = None;
    for (index, byte) in tag.bytes().enumerate() {
        match quote {
            Some(delimiter) if byte == delimiter => quote = None,
            None if matches!(byte, b'\'' | b'"') => quote = Some(byte),
            None if byte == b'>' => return Some(index),
            _ => {}
        }
    }
    None
}

fn attribute<'a>(mut input: &'a str, key: &str) -> Option<&'a str> {
    loop {
        input = input.trim_start_matches(|c: char| c.is_ascii_whitespace() || c == '/');
        if input.is_empty() {
            return None;
        }
        let name_end = input.find(|c: char| c.is_ascii_whitespace() || c == '=')?;
        let (name, rest) = input.split_at(name_end);
        input = rest.trim_start();
        let Some(value) = input.strip_prefix('=') else {
            continue;
        };
        let value = value.trim_start();
        let (value, rest) =
            if let Some(delimiter) = value.chars().next().filter(|c| matches!(c, '\'' | '"')) {
                value[1..].split_once(delimiter)?
            } else {
                value.split_at(
                    value
                        .find(|c: char| c.is_ascii_whitespace())
                        .unwrap_or(value.len()),
                )
            };
        if name.eq_ignore_ascii_case(key) {
            return Some(value);
        }
        input = rest;
    }
}

pub(crate) fn import_bookmarks_html(storage: &Storage, html: &str) -> StorageResult<ImportReport> {
    let tx = Transaction::new_unchecked(&storage.conn, TransactionBehavior::Immediate)?;
    let timestamp = now_ms();
    let mut report = empty_report("Favoris HTML");
    let mut folders = vec![OTHER_BOOKMARKS_FOLDER_ID];
    let mut pending = None;
    let mut entry = None;
    let mut title = String::new();
    let mut input = html;
    while !input.is_empty() {
        let end = input.find('<').unwrap_or(input.len());
        if entry.is_some() {
            decode_entities(&input[..end], &mut title);
        }
        input = &input[end..];
        if input.is_empty() {
            break;
        }
        if let Some(comment) = input.strip_prefix("<!--") {
            input = comment.split_once("-->").map_or("", |(_, rest)| rest);
            continue;
        }
        input = &input[1..];
        if !input.starts_with(|c: char| c.is_ascii_alphabetic() || matches!(c, '/' | '!' | '?')) {
            if entry.is_some() {
                title.push('<');
            }
            continue;
        }
        let Some(end) = tag_end(input) else { break };
        let (tag, rest) = input.split_at(end);
        input = &rest[1..];
        let name_end = tag
            .find(|c: char| c.is_ascii_whitespace())
            .unwrap_or(tag.len());
        let (name, attrs) = tag.split_at(name_end);
        let name = name.trim_end_matches('/').to_ascii_lowercase();
        if !matches!(
            name.as_str(),
            "a" | "/a" | "h3" | "/h3" | "dl" | "/dl" | "dt" | "dd" | "hr"
        ) {
            continue;
        }
        let parent = *folders.last().unwrap();
        match entry.take() {
            Some(Entry::Folder) if !title.trim().is_empty() => {
                pending = Some(title.trim().to_owned())
            }
            Some(Entry::Bookmark(url)) => {
                report.bookmarks_imported +=
                    insert_imported_bookmark(&tx, &url, &title, parent, timestamp)?;
            }
            _ => {}
        }
        title.clear();
        match name.as_str() {
            "dl" => {
                let folder = match pending.take().as_deref() {
                    Some(name) => get_or_create_bookmark_folder(&tx, name, parent, timestamp)?,
                    None => parent,
                };
                folders.push(folder);
            }
            "/dl" => {
                pending = None;
                if folders.len() > 1 {
                    folders.pop();
                }
            }
            "h3" => {
                pending = None;
                entry = Some(Entry::Folder);
            }
            "a" => {
                pending = None;
                if let Some(href) = attribute(attrs, "href") {
                    let mut url = String::new();
                    decode_entities(href.trim(), &mut url);
                    if is_web_bookmark(url.trim()) {
                        entry = Some(Entry::Bookmark(url.trim().to_owned()));
                    }
                }
            }
            _ => {}
        }
    }
    if let Some(Entry::Bookmark(url)) = entry {
        report.bookmarks_imported +=
            insert_imported_bookmark(&tx, &url, &title, *folders.last().unwrap(), timestamp)?;
    }
    tx.commit()?;
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn netscape_bookmarks_preserve_folders_text_and_existing_urls() {
        let storage = Storage::open_in_memory().unwrap();
        let existing = storage
            .add_bookmark("https://saved.example/", "Original", None, 1)
            .unwrap();
        let html = r#"<!DOCTYPE NETSCAPE-Bookmark-file-1>
            <DL><p>
            <dt><h3 add_date="123">Dev &amp; Docs</h3>
            <!-- <DT><A HREF="http://ignored.example">Ignored</A> -->
            <dL><p>
              <DT><A ADD_DATE='123' data-note="a > b"
                     hReF='https://example.test/?x=1&amp;y=2'>Un <b>guide</b> &lt;Rust&gt; &quot;d&#39;ici&quot;</A>
              <DT><H3>Outils</H3>
              <DL>
                <DT><A HREF=https://tools.example/>Outils &#x2605;</A>
                <DT><A HREF="https://saved.example/">Ne remplace pas le titre</A>
                <DT><A HREF="javascript:void(0)">Ignoré</A>
              </DL>
              <DT><A HREF="https://example.test/?x=1&amp;y=2">Doublon</A>
            </DL>
            <DT><A HREF="http://root.example/">Racine
            </DL>"#;
        let report = storage.import_bookmarks_html(html).unwrap();
        assert_eq!(report.bookmarks_imported, 3);
        assert_eq!(report.history_imported, 0);
        assert_eq!(
            storage
                .import_bookmarks_html(html)
                .unwrap()
                .bookmarks_imported,
            0
        );
        assert_eq!(storage.list_bookmarks().unwrap().len(), 4);
        assert_eq!(
            storage.find_bookmark_by_url(&existing.url).unwrap(),
            Some(existing)
        );

        let folders = storage.list_bookmark_folders().unwrap();
        let dev = folders.iter().find(|f| f.name == "Dev & Docs").unwrap();
        let tools = folders.iter().find(|f| f.name == "Outils").unwrap();
        assert_eq!(dev.parent_id, Some(OTHER_BOOKMARKS_FOLDER_ID));
        assert_eq!(tools.parent_id, Some(dev.id));
        let guide = storage
            .find_bookmark_by_url("https://example.test/?x=1&y=2")
            .unwrap()
            .unwrap();
        assert_eq!(guide.folder_id, dev.id);
        assert_eq!(guide.title, "Un guide <Rust> \"d'ici\"");
        let tool = storage
            .find_bookmark_by_url("https://tools.example/")
            .unwrap()
            .unwrap();
        assert_eq!(tool.folder_id, tools.id);
        assert_eq!(tool.title, "Outils ★");
        let root = storage
            .find_bookmark_by_url("http://root.example/")
            .unwrap()
            .unwrap();
        assert_eq!(root.folder_id, OTHER_BOOKMARKS_FOLDER_ID);
        assert_eq!(root.title, "Racine");
    }
}
