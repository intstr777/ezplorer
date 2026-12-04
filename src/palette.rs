//! The command palette (Ctrl+Shift+P): every command, found by typing.
//!
//! The rules follow the fman analysis (see MECHANICS.md): two matching tiers (word starts,
//! then letters in order), shorter names first inside a tier, the keys shown on the right,
//! Tab completes, and the last search comes back unless the palette was cancelled.

use crate::commands::{CommandInfo, KeyMap};
use crate::quicksearch::{folded, in_order, Event, QuickSearch, Row};
use eframe::egui::Context;
use std::rc::Rc;

/// fman's default alias: "copy_path" is also found as "Copy path".
fn english_alias(id: &str) -> String {
    let words = id.replace('_', " ");
    let mut chars = words.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

/// Tier 1: letters taken from the starts of words ("cp" finds "Copy path").
fn word_starts(text: &str, query: &str) -> Option<Vec<usize>> {
    let query = folded(query);
    let mut hits = Vec::new();
    let mut to_next_word = false;
    for (i, ch) in folded(text).into_iter().enumerate() {
        if hits.len() == query.len() {
            break;
        }
        if to_next_word {
            to_next_word = ch != ' ';
        } else if ch == query[hits.len()] {
            hits.push(i);
        } else {
            to_next_word = ch != ' ';
        }
    }
    (hits.len() == query.len()).then_some(hits)
}

struct Item {
    id: &'static str,
    title: &'static str,
    english: String,
    /// The English name is the one that matched.
    by_english: bool,
    hits: Vec<usize>,
    tier: usize,
}

impl Item {
    fn matched(&self) -> &str {
        if self.by_english {
            &self.english
        } else {
            self.title
        }
    }
}

/// Each command once, under whichever of its two names matches best.
fn suggest(commands: &[&'static CommandInfo], query: &str) -> Vec<Item> {
    let mut out: Vec<Item> = commands
        .iter()
        .filter_map(|c| {
            let english = english_alias(c.id);
            let (tier, by_english, hits) = word_starts(c.title, query)
                .map(|h| (0, false, h))
                .or_else(|| word_starts(&english, query).map(|h| (0, true, h)))
                .or_else(|| in_order(c.title, query).map(|h| (1, false, h)))
                .or_else(|| in_order(&english, query).map(|h| (1, true, h)))?;
            Some(Item { id: c.id, title: c.title, english, by_english, hits, tier })
        })
        .collect();
    out.sort_by(|a, b| {
        (a.tier, a.matched().chars().count(), a.matched()).cmp(&(b.tier, b.matched().chars().count(), b.matched()))
    });
    out
}

fn row(item: &Item, keys: &KeyMap) -> Row {
    let (title_hits, sub_hits) =
        if item.by_english { (Vec::new(), item.hits.clone()) } else { (item.hits.clone(), Vec::new()) };
    Row {
        value: item.id.to_string(),
        title: item.title.to_string(),
        title_hits,
        sub: item.english.clone(),
        sub_hits,
        hint: keys.shortcuts_for(item.id).join(", "),
        completion: item.matched().to_string(),
    }
}

/// The last accepted search; it comes back when the palette opens again.
#[derive(Clone)]
pub struct Last {
    pub query: String,
    pub command: &'static str,
}

pub enum Outcome {
    Open,
    Cancelled,
    Run(Last),
}

pub struct Palette {
    commands: Vec<&'static CommandInfo>,
    search: QuickSearch,
}

impl Palette {
    pub fn new(commands: Vec<&'static CommandInfo>, last: Option<&Last>) -> Self {
        let query = last.map(|l| l.query.clone()).unwrap_or_default();
        let selected = last
            .and_then(|l| suggest(&commands, &query).iter().position(|i| i.id == l.command))
            .unwrap_or(0);
        let mut search = QuickSearch::new("command_palette", 620.0, "실행할 명령 검색 (예: 새 폴더, cp)", query);
        search.select(selected);
        Self { commands, search }
    }

    pub fn show(&mut self, ctx: &Context, keys: &KeyMap) -> Outcome {
        let mut rows = Rc::new(Vec::new());
        let commands = &self.commands;
        let event = self.search.show(ctx, "일치하는 명령이 없습니다.", |query, _| {
            rows = Rc::new(suggest(commands, query).iter().map(|i| row(i, keys)).collect());
            rows.clone()
        });
        let index = match event {
            Event::Open => return Outcome::Open,
            Event::Cancel => return Outcome::Cancelled,
            Event::Click(i) => i,
            Event::Enter => self.search.selected,
            Event::Tab => {
                if let Some(r) = rows.get(self.search.selected) {
                    self.search.complete(r.completion.clone());
                    ctx.request_repaint();
                }
                return Outcome::Open;
            }
        };
        match rows.get(index).and_then(|r| crate::commands::find(&r.value)) {
            Some(info) => Outcome::Run(Last { query: self.search.query.clone(), command: info.id }),
            None => Outcome::Open,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(query: &str) -> Vec<&'static str> {
        let all: Vec<&'static CommandInfo> = crate::commands::COMMANDS.iter().collect();
        suggest(&all, query).iter().map(|i| i.id).collect()
    }

    #[test]
    fn initials_find_commands() {
        assert_eq!(word_starts("Command palette", "cp"), Some(vec![0, 8]));
        assert_eq!(word_starts("Copy path", "cpa"), Some(vec![0, 5, 6]));
        assert_eq!(word_starts("Copy path", "op"), None);
        let cp = found("cp");
        assert_eq!(cp[0], "copy_path");
        // shorter names come first in a tier: "Cursor page up" is shorter than "Command palette"
        assert!(cp[..4].contains(&"command_palette"));
    }

    #[test]
    fn korean_names_find_commands() {
        assert_eq!(found("새 폴더")[0], "new_folder");
        assert_eq!(found("새폴")[0], "new_folder");
        assert_eq!(found("휴지통")[0], "delete");
    }

    #[test]
    fn word_starts_come_before_letters_in_order() {
        let all: Vec<&'static CommandInfo> = crate::commands::COMMANDS.iter().collect();
        let items = suggest(&all, "de");
        assert!(items.windows(2).all(|w| w[0].tier <= w[1].tier));
        assert_eq!(items[0].id, "delete");
        assert!(found("qqqq").is_empty());
        assert_eq!(found("").len(), all.len());
    }
}
