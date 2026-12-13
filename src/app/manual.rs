use std::sync::LazyLock;

use eframe::egui;

use super::theme;

pub const TITLE: &str = "User manual";

pub const DEFAULT_WIDTH: f32 = 380.0;

pub const MIN_WIDTH: f32 = 300.0;

pub const MAX_WIDTH: f32 = 560.0;

const SOURCE: &str = include_str!("../../docs/manual.md");

static BLOCKS: LazyLock<Vec<(InApp, Block)>> = LazyLock::new(|| parse(SOURCE));

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum InApp {
    #[default]
    Shown,
    MacOnly,
    Hidden,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Span {
    pub text: String,
    pub bold: bool,
}

pub type Line = Vec<Span>;

#[derive(Debug, Clone, PartialEq)]
pub enum Block {
    Title(String),
    Heading(String),
    Paragraph(Line),
    Step(String, Line),
    Bullet(Line),
    Table(Vec<Vec<Line>>),
}

enum Kind<'a> {
    Blank,
    Mark(InApp),
    Title(&'a str),
    Heading(&'a str),
    Bullet(&'a str),
    Step(&'a str, &'a str),
    Row(Vec<&'a str>),
    Text(&'a str),
}

fn kind(line: &str) -> Kind<'_> {
    if line.is_empty() {
        return Kind::Blank;
    }
    match line {
        "<!-- app: mac only -->" => return Kind::Mark(InApp::MacOnly),
        "<!-- app: hidden -->" => return Kind::Mark(InApp::Hidden),
        _ => {}
    }
    if let Some(text) = line.strip_prefix("## ") {
        return Kind::Heading(text);
    }
    if let Some(text) = line.strip_prefix("# ") {
        return Kind::Title(text);
    }
    if let Some(text) = line.strip_prefix("- ") {
        return Kind::Bullet(text);
    }
    if line.starts_with('|') {
        return Kind::Row(line.trim_matches('|').split('|').map(str::trim).collect());
    }
    match line.split_once(". ") {
        Some((number, text))
            if !number.is_empty() && number.chars().all(|c| c.is_ascii_digit()) =>
        {
            Kind::Step(number, text)
        }
        _ => Kind::Text(line),
    }
}

fn is_rule(cells: &[&str]) -> bool {
    cells
        .iter()
        .all(|cell| !cell.is_empty() && cell.chars().all(|c| c == '-' || c == ':'))
}

fn spans(text: &str) -> Line {
    text.split("**")
        .enumerate()
        .filter(|(_, piece)| !piece.is_empty())
        .map(|(i, piece)| Span {
            text: piece.to_string(),
            bold: i % 2 == 1,
        })
        .collect()
}

#[derive(Default)]
struct Parser {
    blocks: Vec<(InApp, Block)>,
    mark: InApp,
    paragraph: String,
    table: Vec<Vec<Line>>,
}

impl Parser {
    fn push(&mut self, block: Block) {
        let in_app = std::mem::take(&mut self.mark);
        self.blocks.push((in_app, block));
    }

    fn flush(&mut self, next: Option<&Kind>) {
        if !matches!(next, Some(Kind::Text(_))) && !self.paragraph.is_empty() {
            let text = std::mem::take(&mut self.paragraph);
            self.push(Block::Paragraph(spans(&text)));
        }
        if !matches!(next, Some(Kind::Row(_))) && !self.table.is_empty() {
            let rows = std::mem::take(&mut self.table);
            self.push(Block::Table(rows));
        }
    }
}

pub fn parse(source: &str) -> Vec<(InApp, Block)> {
    let mut parser = Parser::default();
    for line in source.lines() {
        let kind = kind(line.trim());
        parser.flush(Some(&kind));
        match kind {
            Kind::Blank => {}
            Kind::Mark(in_app) => parser.mark = in_app,
            Kind::Title(text) => parser.push(Block::Title(text.to_string())),
            Kind::Heading(text) => parser.push(Block::Heading(text.to_string())),
            Kind::Bullet(text) => parser.push(Block::Bullet(spans(text))),
            Kind::Step(number, text) => parser.push(Block::Step(number.to_string(), spans(text))),
            Kind::Row(cells) if is_rule(&cells) => {}
            Kind::Row(cells) => parser.table.push(cells.into_iter().map(spans).collect()),
            Kind::Text(text) => {
                if !parser.paragraph.is_empty() {
                    parser.paragraph.push(' ');
                }
                parser.paragraph.push_str(text);
            }
        }
    }
    parser.flush(None);
    parser.blocks
}

const HEADING_GAP: f32 = 20.0;
const BLOCK_GAP: f32 = 9.0;
const ITEM_GAP: f32 = 5.0;

const MARKER_WIDTH: f32 = 22.0;

const COLUMN_GAP: f32 = 16.0;
const FIRST_COLUMN_SHARE: f32 = 0.45;

fn gap(before: &Block, block: &Block) -> f32 {
    match (before, block) {
        (_, Block::Heading(_)) => HEADING_GAP,
        (Block::Step(..), Block::Step(..)) | (Block::Bullet(_), Block::Bullet(_)) => ITEM_GAP,
        _ => BLOCK_GAP,
    }
}

fn job(ui: &egui::Ui, parts: impl IntoIterator<Item = egui::RichText>) -> egui::text::LayoutJob {
    let mut job = egui::text::LayoutJob::default();
    for part in parts {
        let font = egui::FontSelection::Default;
        part.append_to(&mut job, ui.style(), font, ui.text_valign());
    }
    job
}

fn body(ui: &egui::Ui, line: &Line, bold: &egui::FontId) -> egui::text::LayoutJob {
    job(
        ui,
        line.iter().map(|span| {
            let text = egui::RichText::new(&span.text);
            if span.bold {
                text.font(bold.clone()).strong()
            } else {
                text
            }
        }),
    )
}

fn uniform(
    ui: &egui::Ui,
    line: &Line,
    look: impl Fn(egui::RichText) -> egui::RichText,
) -> egui::text::LayoutJob {
    job(
        ui,
        line.iter()
            .map(|span| look(egui::RichText::new(&span.text))),
    )
}

fn hanging(
    ui: &mut egui::Ui,
    lead_width: f32,
    lead: impl FnOnce(&mut egui::Ui),
    rest: impl FnOnce(&mut egui::Ui),
) {
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        ui.allocate_ui_with_layout(
            egui::vec2(lead_width, 0.0),
            egui::Layout::top_down(egui::Align::LEFT),
            |ui| {
                ui.set_width(lead_width);
                lead(ui);
            },
        );
        ui.vertical(rest);
    });
}

fn dot(ui: &mut egui::Ui) {
    let height = ui.text_style_height(&egui::TextStyle::Body);
    let (rect, _) = ui.allocate_exact_size(egui::vec2(MARKER_WIDTH, height), egui::Sense::hover());
    let centre = egui::pos2(rect.left() + 7.0, rect.center().y);
    ui.painter()
        .circle_filled(centre, 2.0, ui.visuals().text_color());
}

fn system_keys(ctx: &egui::Context, keys: &str) -> String {
    keys.split(", ")
        .map(|key| {
            super::SHORTCUTS
                .iter()
                .find(|(shortcut, _)| shortcut.format(&egui::ModifierNames::NAMES, false) == key)
                .map_or_else(
                    || key.to_string(),
                    |(shortcut, _)| ctx.format_shortcut(shortcut),
                )
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn table(ui: &mut egui::Ui, rows: &[Vec<Line>], bold: &egui::FontId) {
    let rows: Vec<Vec<Line>> = rows
        .iter()
        .enumerate()
        .map(|(i, row)| {
            let mut row = row.clone();
            if let Some(keys) = row.first_mut().filter(|_| i > 0) {
                let text: String = keys.iter().map(|span| span.text.as_str()).collect();
                *keys = vec![Span {
                    text: system_keys(ui.ctx(), &text),
                    bold: false,
                }];
            }
            row
        })
        .collect();
    let rows = &rows;
    let first = |ui: &egui::Ui, row: usize, line: &Line| {
        if row == 0 {
            uniform(ui, line, egui::RichText::weak)
        } else {
            uniform(ui, line, |text| text.font(bold.clone()).strong())
        }
    };
    let widest = rows
        .iter()
        .enumerate()
        .filter_map(|(i, row)| Some(first(ui, i, row.first()?)))
        .map(|job| ui.painter().layout_job(job).size().x)
        .fold(0.0, f32::max);
    let lead_width = (widest + COLUMN_GAP).min(ui.available_width() * FIRST_COLUMN_SHARE);
    for (i, row) in rows.iter().enumerate() {
        let Some((key, others)) = row.split_first() else {
            continue;
        };
        if i > 0 {
            ui.add_space(ITEM_GAP);
        }
        hanging(
            ui,
            lead_width,
            |ui| {
                ui.set_max_width(lead_width - COLUMN_GAP);
                ui.label(first(ui, i, key));
            },
            |ui| {
                for cell in others {
                    let text = if i == 0 {
                        uniform(ui, cell, egui::RichText::weak)
                    } else {
                        body(ui, cell, bold)
                    };
                    ui.label(text);
                }
            },
        );
    }
}

pub fn headings() -> impl Iterator<Item = &'static str> {
    BLOCKS.iter().filter_map(|(_, block)| match block {
        Block::Heading(text) => Some(text.as_str()),
        _ => None,
    })
}

fn shown_here(in_app: InApp, block: &Block, mac: bool) -> bool {
    let shown = match in_app {
        InApp::Shown => true,
        InApp::MacOnly => mac,
        InApp::Hidden => false,
    };
    shown && !matches!(block, Block::Title(_))
}

pub fn show(ui: &mut egui::Ui, jump: Option<usize>) {
    let bold = theme::bold_font(ui.ctx(), theme::SIZE_BODY);
    let mac = matches!(ui.ctx().os(), egui::os::OperatingSystem::Mac);
    ui.spacing_mut().item_spacing.y = 0.0;
    let mut before: Option<&Block> = None;
    let mut section = 0;
    for (in_app, block) in BLOCKS.iter() {
        if !shown_here(*in_app, block, mac) {
            continue;
        }
        if let Some(before) = before {
            ui.add_space(gap(before, block));
        }
        match block {
            Block::Title(_) => {}
            Block::Heading(text) => {
                if jump == Some(section) {
                    ui.scroll_to_cursor(Some(egui::Align::TOP));
                }
                section += 1;
                ui.heading(text);
            }
            Block::Paragraph(line) => {
                ui.label(body(ui, line, &bold));
            }
            Block::Step(number, line) => hanging(
                ui,
                MARKER_WIDTH,
                |ui| {
                    ui.label(format!("{number}."));
                },
                |ui| {
                    ui.label(body(ui, line, &bold));
                },
            ),
            Block::Bullet(line) => hanging(ui, MARKER_WIDTH, dot, |ui| {
                ui.label(body(ui, line, &bold));
            }),
            Block::Table(rows) => table(ui, rows, &bold),
        }
        before = Some(block);
    }
    ui.add_space(BLOCK_GAP);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(line: &Line) -> String {
        line.iter().map(|span| span.text.as_str()).collect()
    }

    fn words(blocks: &[(InApp, Block)]) -> Vec<String> {
        let mut out = String::new();
        for (_, block) in blocks {
            match block {
                Block::Title(t) | Block::Heading(t) => out.push_str(t),
                Block::Paragraph(line) | Block::Bullet(line) => out.push_str(&text(line)),
                Block::Step(number, line) => out.push_str(&format!("{number}. {}", text(line))),
                Block::Table(rows) => {
                    for cell in rows.iter().flatten() {
                        out.push_str(&text(cell));
                        out.push(' ');
                    }
                }
            }
            out.push(' ');
        }
        out.split_whitespace().map(str::to_string).collect()
    }

    #[test]
    fn it_reads_each_kind_of_line_the_manual_uses() {
        let source = "# Title\n\nPlain **bold** end,\nnext line.\n\n## Head\n\n1. Do **this**.\n\
                      2. Then that.\n\n- A point\n\n| Key | What |\n|---|---|\n| F1 | Help |\n\n\
                      <!-- app: mac only -->\nFor a Mac.\n<!-- app: hidden -->\n| Not | Here |\n";
        let plain = |text: &str| Span {
            text: text.to_string(),
            bold: false,
        };
        let bold = |text: &str| Span {
            text: text.to_string(),
            bold: true,
        };
        let shown = |block| (InApp::Shown, block);
        assert_eq!(
            parse(source),
            [
                shown(Block::Title("Title".to_string())),
                shown(Block::Paragraph(vec![
                    plain("Plain "),
                    bold("bold"),
                    plain(" end, next line.")
                ])),
                shown(Block::Heading("Head".to_string())),
                shown(Block::Step(
                    "1".to_string(),
                    vec![plain("Do "), bold("this"), plain(".")]
                )),
                shown(Block::Step("2".to_string(), vec![plain("Then that.")])),
                shown(Block::Bullet(vec![plain("A point")])),
                shown(Block::Table(vec![
                    vec![vec![plain("Key")], vec![plain("What")]],
                    vec![vec![plain("F1")], vec![plain("Help")]],
                ])),
                (InApp::MacOnly, Block::Paragraph(vec![plain("For a Mac.")])),
                (
                    InApp::Hidden,
                    Block::Table(vec![vec![vec![plain("Not")], vec![plain("Here")]]])
                ),
            ]
        );
    }

    #[test]
    fn the_manual_parses_with_no_word_lost_and_no_markdown_left() {
        let blocks = parse(SOURCE);
        let stripped: String = SOURCE
            .lines()
            .filter(|line| !line.starts_with("|-") && !line.starts_with("<!--"))
            .map(|line| {
                let line = line.trim_start_matches('#').trim_start_matches("- ");
                format!("{} ", line.replace("**", "").replace('|', " "))
            })
            .collect();
        let expected: Vec<String> = stripped.split_whitespace().map(str::to_string).collect();
        assert_eq!(words(&blocks), expected, "every word is shown, in order");

        for line in SOURCE.lines() {
            assert_eq!(
                line.matches("**").count() % 2,
                0,
                "a ** without its pair: {line:?}"
            );
        }
        for word in words(&blocks) {
            for mark in ["**", "|", "`", "](", "#", "<!--"] {
                assert!(!word.contains(mark), "{word:?} still holds {mark:?}");
            }
        }
        assert_eq!(
            blocks
                .iter()
                .filter(|(_, b)| matches!(b, Block::Title(_)))
                .count(),
            1,
            "one title, which the panel's own title replaces"
        );
        for (_, block) in &blocks {
            if let Block::Table(rows) = block {
                assert!(rows.len() > 1, "a table has rows under its column names");
                assert!(rows.iter().all(|row| row.len() == 2), "and two columns");
            }
        }
    }

    #[test]
    fn the_paragraphs_for_a_mac_are_shown_on_a_mac_and_the_one_on_ctrl_nowhere() {
        let paragraphs = |mac: bool| -> Vec<String> {
            BLOCKS
                .iter()
                .filter(|(in_app, block)| shown_here(*in_app, block, mac))
                .filter_map(|(_, block)| match block {
                    Block::Paragraph(line) => Some(text(line)),
                    _ => None,
                })
                .collect()
        };
        let cmd_note =
            "On a Mac, press Cmd where this table says Ctrl, and Option where it says Alt.";
        assert!(
            SOURCE.contains(cmd_note),
            "the file tells a Mac user how to read its table"
        );
        let fn_key = "On a Mac laptop, hold Fn while you press F1.";
        assert!(paragraphs(true).iter().any(|p| p == fn_key));
        for mac in [false, true] {
            assert!(
                paragraphs(mac).iter().all(|p| p != cmd_note),
                "the app names the keys itself"
            );
        }
        assert!(
            paragraphs(false).iter().all(|p| !p.starts_with("On a Mac")),
            "nothing for a Mac on another system"
        );
        assert!(paragraphs(false).len() + 1 == paragraphs(true).len());
    }

    #[test]
    fn the_keys_are_written_in_the_systems_own_names() {
        // The keys are named inside a frame: egui has its fonts only then.
        let named = |os: egui::os::OperatingSystem, keys: &str| {
            let ctx = egui::Context::default();
            ctx.set_os(os);
            let mut out = String::new();
            let _ = ctx.run_ui(egui::RawInput::default(), |ui| {
                out = system_keys(ui.ctx(), keys);
            });
            out
        };
        use egui::os::OperatingSystem::{Mac, Nix};
        assert_eq!(named(Nix, "Ctrl+Shift+O"), "Ctrl+Shift+O");
        assert_eq!(named(Nix, "1, 2, 3, 4"), "1, 2, 3, 4");
        let open = named(Mac, "Ctrl+O");
        assert!(!open.contains("Ctrl") && open != "Ctrl+O", "{open}");
        let fits = named(Mac, "Alt+1, Alt+2, Alt+3");
        assert!(
            !fits.contains("Alt") && fits.matches(", ").count() == 2,
            "{fits}"
        );
        assert_eq!(named(Mac, "Key"), "Key", "not a shortcut");
    }

    #[test]
    fn the_manual_says_where_to_find_itself() {
        let item = format!("**{TITLE}…**");
        assert!(SOURCE.contains(&item), "it names Help's {item}");
        assert!(
            SOURCE.contains(&format!("**{TITLE}**")),
            "and the start screen's button"
        );
    }

    #[test]
    fn the_keys_table_lists_every_shortcut_once_and_no_other() {
        use std::collections::BTreeSet;
        let listed: Vec<String> = BLOCKS
            .iter()
            .filter_map(|(_, block)| match block {
                Block::Table(rows) => Some(rows),
                _ => None,
            })
            .flat_map(|rows| rows.iter().skip(1))
            .flat_map(|row| {
                let keys = text(&row[0]);
                keys.split(", ").map(str::to_string).collect::<Vec<_>>()
            })
            .collect();
        let real: BTreeSet<String> = super::super::SHORTCUTS
            .iter()
            .map(|(shortcut, _)| shortcut.format(&egui::ModifierNames::NAMES, false))
            .collect();
        let unique: BTreeSet<String> = listed.iter().cloned().collect();
        assert_eq!(unique.len(), listed.len(), "no key twice: {listed:?}");
        assert_eq!(unique, real, "the table and the app's shortcuts agree");
    }
}
