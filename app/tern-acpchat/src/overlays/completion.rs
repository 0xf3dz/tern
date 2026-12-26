//! Completions for the composer (← Hermes `completion.tsx`): `/` at the
//! start of the draft lists local and agent commands; an `@token` lists the
//! working directory's files. A word starting with a plugin's trigger (`@`
//! too) lists what the plugin suggests, in its order
//! ([`crate::suggest`]); the rows for the text before stay until it answers,
//! and the chat's own come when it leaves the word to them.
//!
//! A caret-anchored list (`omp.autocomplete`):
//! ↑/↓ move, Tab accepts, Enter accepts a row that changes the token (else
//! the draft is sent), Esc closes. Once the draft reads `/command ` and the
//! agent's command takes input, its `input.hint` shows as ghost text until
//! an argument is typed.

use std::path::Path;

use stencil_acp::acp;
use stencil_textbuf::trigger::{self, Start};
use tern_sdk::{Key, Node, ui};

use crate::{
	composer::Composer,
	files::Files,
	msg::Msg,
	overlay::{Action, item_key},
	suggest::{Ask, Command, Plugins, Suggestion, With},
};

/// The completion list's key in `layer` (its events arrive as
/// `Msg::Overlay(KEY, …)`).
pub const KEY: &str = "complete";
/// The most rows offered.
const LIMIT: usize = 50;

/// One row.
struct Row {
	/// What replaces the token.
	text:   String,
	/// What the row shows.
	label:  String,
	/// A dim second column.
	detail: Option<String>,
	/// Its icon's name.
	icon:   Option<String>,
}

impl Row {
	/// The mention of file `path`.
	fn file(path: &str) -> Self {
		Self {
			text:   if path.contains(char::is_whitespace) || path.contains(['\\', '\'', '"']) {
				format!("@'{}' ", path.replace('\'', "'\\''"))
			} else {
				format!("@{path} ")
			},
			label:  path.to_owned(),
			detail: None,
			icon:   Some(
				if path.ends_with('/') {
					"folder"
				} else {
					"file"
				}
				.to_owned(),
			),
		}
	}
}

impl From<Suggestion> for Row {
	fn from(suggestion: Suggestion) -> Self {
		let row = match suggestion.with {
			With::Path(path) => Self::file(&path),
			With::Insert(text) => {
				Self { text: format!("{text} "), label: text, detail: None, icon: None }
			},
		};
		Self {
			text:   row.text,
			label:  suggestion.label.unwrap_or(row.label),
			detail: suggestion.detail,
			icon:   suggestion.icon.or(row.icon),
		}
	}
}

/// What the list's rows come from.
pub struct Sources<'a> {
	/// The commands of a leading `/` (`(name, description)`).
	pub commands: &'a [(String, String)],
	/// The agent's id.
	pub agent:    &'a str,
	/// The agent's command list.
	pub listed:   &'a [acp::AvailableCommand],
	/// The files of an `@token`.
	pub files:    &'a mut Files,
	/// The plugins and their triggers.
	pub plugins:  &'a mut Plugins,
	/// The working directory.
	pub cwd:      &'a Path,
}

/// The composer's completion list.
#[derive(Default)]
pub struct Completion {
	/// The rows; empty while closed.
	rows:     Vec<Row>,
	/// The highlighted row.
	selected: usize,
	/// The text before the caret the rows answer.
	before:   String,
	/// Where an accepted row replaces the text before the caret (bytes).
	from:     usize,
	/// The query marked in the labels.
	query:    String,
	/// The text before the caret last looked at; `None` before the first.
	asked:    Option<String>,
	/// The input hint of the command the draft names, while no argument is
	/// typed.
	hint:     Option<String>,
	/// The trigger of the plugin the word at the caret is up to.
	trigger:  Option<char>,
	/// The ask whose answer the rows wait for.
	waiting:  Option<u64>,
}

/// The byte index of UTF-16 offset `at` in `text`.
fn byte_at(text: &str, at: usize) -> usize {
	let mut units = 0;
	for (i, c) in text.char_indices() {
		if units >= at {
			return i;
		}
		units += c.len_utf16();
	}
	text.len()
}

/// The UTF-16 length of `text`.
fn len16(text: &str) -> usize {
	text.encode_utf16().count()
}

/// The `input.hint` of the agent command `before` reads as `/name ` (one
/// space, no argument yet).
fn input_hint(before: &str, agent: &[acp::AvailableCommand]) -> Option<String> {
	let name = before.strip_circumfix('/', ' ')?;
	if name.is_empty() || name.contains(char::is_whitespace) {
		return None;
	}
	let command = agent.iter().find(|c| c.name == name)?;
	match command.input.as_ref()? {
		acp::AvailableCommandInput::Unstructured(input) => Some(input.hint.trim())
			.filter(|h| !h.is_empty())
			.map(str::to_owned),
		_ => None,
	}
}

/// What follows the last `/` of `path`.
fn last_segment(path: &str) -> &str {
	path.rsplit_once('/').map_or(path, |(_, name)| name)
}

/// The files of `cwd` that match `query`, best first.
fn file_rows(query: &str, files: &mut Files, cwd: &Path) -> Vec<Row> {
	stencil_textbuf::fuzzy::rank(files.list(cwd).iter(), query, |path| path.as_str())
		.into_iter()
		.take(LIMIT)
		.map(|hit| Row::file(hit.item))
		.collect()
}

impl Completion {
	/// Whether the list shows.
	pub const fn is_open(&self) -> bool {
		!self.rows.is_empty()
	}

	/// Looks again when the text before `composer`'s caret changed: asks the
	/// plugin a word's first character triggers, else lists the commands for
	/// a leading `/` and the files for an `@token`. A draft reading `/name `
	/// for an agent's command with `input.hint` ghosts the hint.
	pub fn update(&mut self, composer: &Composer, from: &mut Sources<'_>) {
		let before = &composer.text[..byte_at(&composer.text, composer.cursor)];
		if self.asked.as_deref() == Some(before) {
			return;
		}
		self.asked = Some(before.to_owned());
		self.hint = input_hint(before, from.listed);
		self.waiting = None;
		let word = from.plugins.triggers().iter().find_map(|&trigger| {
			let mut utf8 = [0; char::MAX_LEN_UTF8];
			let found = trigger::find(
				before,
				before.len(),
				trigger.encode_utf8(&mut utf8),
				Start::Token,
				None,
			)?;
			Some((trigger, found))
		});
		let Some((trigger, found)) = word else {
			self.trigger = None;
			self.list(before, from);
			return;
		};
		// The rows of the same word stay until the answer comes, and can be
		// accepted meanwhile.
		let start = found.range.start;
		if self.trigger != Some(trigger) || self.before.get(..start) != Some(&before[..start]) {
			self.rows.clear();
			self.selected = 0;
		}
		self.trigger = Some(trigger);
		self.set_word(before, start, last_segment(found.query));
		self.waiting = Some(
			from.plugins.ask(Ask {
				trigger,
				query: found.query.to_owned(),
				agent: from.agent.to_owned(),
				cwd: from.cwd.to_owned(),
				commands: from
					.listed
					.iter()
					.map(|c| Command { name: c.name.clone(), description: c.description.clone() })
					.collect(),
			}),
		);
	}

	/// Takes the plugins' answer to ask `id`: their `rows`, or for `None` the
	/// files of `cwd` when the word is an `@token`. False when the list waits
	/// for no such answer (the draft moved on, Esc closed it).
	pub fn answer(
		&mut self,
		id: u64,
		rows: Option<Vec<Suggestion>>,
		files: &mut Files,
		cwd: &Path,
	) -> bool {
		if self.waiting.take_if(|waiting| *waiting == id).is_none() {
			return false;
		}
		self.selected = 0;
		self.rows = match rows {
			Some(rows) => rows.into_iter().map(Row::from).collect(),
			None if self.trigger == Some('@') => file_rows(&self.before[self.from + 1..], files, cwd),
			None => Vec::new(),
		};
		true
	}

	/// Lists the chat's own rows for `before`.
	fn list(&mut self, before: &str, from: &mut Sources<'_>) {
		self.rows.clear();
		self.selected = 0;
		if before.contains('\n') {
			return;
		}
		let commands = from.commands;
		if let Some(found) = trigger::find(before, before.len(), "/", Start::Line, None)
			&& found.range.start == 0
		{
			let mut query = found.query;
			let canonical;
			if let Some(skill) = query.strip_prefix("ck-")
				&& !commands.iter().any(|(name, _)| name.starts_with(query))
				&& commands.iter().any(|(name, _)| {
					name
						.strip_prefix("ck:")
						.is_some_and(|s| s.starts_with(skill))
				}) {
				canonical = format!("ck:{skill}");
				query = &canonical;
			}
			let ranked =
				stencil_textbuf::fuzzy::rank(commands.iter(), query, |(name, _)| name.as_str());
			self.rows = ranked
				.into_iter()
				.take(LIMIT)
				.map(|hit| Row {
					text:   format!("/{} ", hit.item.0),
					label:  hit.item.0.clone(),
					detail: (!hit.item.1.is_empty()).then(|| hit.item.1.clone()),
					icon:   Some("slash".to_owned()),
				})
				.collect();
			self.set_word(before, 0, query);
		} else if let Some(found) = trigger::find(before, before.len(), "@", Start::Token, None) {
			self.rows = file_rows(found.query, from.files, from.cwd);
			self.set_word(before, found.range.start, last_segment(found.query));
		}
	}

	/// The rows answer `before`, whose word from byte `from` on they replace;
	/// `mark` is marked in them.
	fn set_word(&mut self, before: &str, from: usize, mark: &str) {
		before.clone_into(&mut self.before);
		self.from = from;
		mark.clone_into(&mut self.query);
	}

	/// Agents may advertise commands after the user has already typed `/`.
	pub fn commands_changed(&mut self) {
		if self.trigger.is_some() || self.asked.as_deref().is_some_and(|s| s.starts_with('/')) {
			self.asked = None;
		}
	}

	/// Hides the list until the text before the caret changes.
	pub fn dismiss(&mut self) {
		self.rows.clear();
		self.trigger = None;
		self.waiting = None;
	}

	/// The text before the caret with row `i` accepted.
	fn applied(&self, i: usize) -> Option<String> {
		let row = self.rows.get(i)?;
		Some(format!("{}{}", &self.before[..self.from], row.text))
	}

	/// The dim suffix the highlighted row would add at the caret, or the
	/// command's input hint while its argument is still empty.
	pub fn ghost(&self, composer: &Composer) -> String {
		if composer.cursor != len16(&composer.text) {
			return String::new();
		}
		if !self.is_open()
			&& let Some(hint) = &self.hint
			&& self.asked.as_deref() == Some(composer.text.as_str())
		{
			return hint.clone();
		}
		self
			.applied(self.selected)
			.and_then(|next| next.strip_prefix(composer.text.as_str()).map(str::to_owned))
			.unwrap_or_default()
	}

	/// Keys while the list is open; whether the key was used.
	pub fn key_press(&mut self, key: &Key, composer: &mut Composer) -> bool {
		if !self.is_open() {
			return false;
		}
		let count = self.rows.len();
		if key.is("up") {
			self.selected = (self.selected + count - 1) % count;
			true
		} else if key.is("down") {
			self.selected = (self.selected + 1) % count;
			true
		} else if key.is("escape") {
			self.dismiss();
			true
		} else if key.is("tab") {
			self.accept(self.selected, composer)
		} else if key.is("enter") {
			// Enter on a row the draft already reads sends it.
			let changes = self
				.applied(self.selected)
				.is_some_and(|next| next.trim_end() != self.before.trim_end());
			if changes {
				self.accept(self.selected, composer)
			} else {
				self.dismiss();
				false
			}
		} else {
			false
		}
	}

	/// A click on the list: `Select` highlights a row, `Activate` accepts it.
	pub fn action(&mut self, action: &Action, composer: &mut Composer) {
		match action {
			Action::Select(item) => {
				if let Ok(i) = item_key(item).parse::<usize>() {
					self.selected = i;
				}
			},
			Action::Activate(item) => {
				if let Ok(i) = item_key(item).parse::<usize>() {
					self.accept(i, composer);
				}
			},
			_ => {},
		}
	}

	/// Replaces the text before the caret with row `i` accepted; false when
	/// the rows answer older text than the draft's.
	fn accept(&mut self, i: usize, composer: &mut Composer) -> bool {
		let before = &composer.text[..byte_at(&composer.text, composer.cursor)];
		if before != self.before {
			return false;
		}
		let Some(row) = self.rows.get(i) else {
			return false;
		};
		let from = len16(&self.before[..self.from]);
		composer.splice(from, composer.cursor, &row.text);
		self.dismiss();
		true
	}

	/// The list's overlay for `layer`, anchored at `input`'s caret (none
	/// while closed).
	pub fn node(&self, input: &str) -> Option<Node<Msg>> {
		if !self.is_open() {
			return None;
		}
		let list_id = format!("layer.{KEY}.select.list");
		let msg = |action: Action| Msg::Overlay(KEY.to_owned(), action);
		let rows = self.rows.iter().enumerate().map(|(i, r)| {
			let mut item = ui::item(r.label.as_str()).key(i);
			if let Some(icon) = &r.icon {
				item = item.icon(icon.as_str());
			}
			if let Some(detail) = &r.detail {
				item = item.detail(ui::span(detail.as_str()).style("dim"));
			}
			item
		});
		Some(
			ui::overlay()
				.anchor(ui::Anchor::Caret(input.to_owned()))
				.key(KEY)
				.role("omp.autocomplete")
				.child(
					ui::col().key("select").role("omp.select").child(
						ui::list()
							.key("list")
							.max_lines(8)
							.filter(self.query.as_str())
							.empty(if self.from > 0 {
								stencil_i18n::tr!("overlays_completion.no_files").into_owned()
							} else {
								stencil_i18n::tr!("overlays_completion.no_commands").into_owned()
							})
							.selected(format!("{list_id}.{}", self.selected))
							.on_select(move |item| msg(Action::Select(item.to_owned())))
							.on_activate(move |item| msg(Action::Activate(item.to_owned())))
							.children(rows),
					),
				)
				.into(),
		)
	}
}

#[cfg(test)]
mod tests {
	use super::*;
	use crate::{
		history::History,
		suggest::{News, Suggester},
	};

	/// A composer reading `text`, the caret at its end.
	fn composer(text: &str) -> Composer {
		let mut composer = Composer::new(History::default());
		composer.set(text, None);
		composer
	}

	/// The agent's `/review <file>` and plain `/compact`.
	fn agent() -> Vec<acp::AvailableCommand> {
		vec![
			acp::AvailableCommand::new("review", "Review a file").input(
				acp::AvailableCommandInput::Unstructured(acp::UnstructuredCommandInput::new(
					"file to review",
				)),
			),
			acp::AvailableCommand::new("compact", "Compact the context"),
		]
	}

	/// `completion` looks at `composer` with the chat's own rows alone.
	fn look(
		completion: &mut Completion,
		composer: &Composer,
		commands: &[(String, String)],
		listed: &[acp::AvailableCommand],
		cwd: &Path,
	) {
		completion.update(composer, &mut Sources {
			commands,
			agent: "pi",
			listed,
			files: &mut Files::default(),
			plugins: &mut Plugins::default(),
			cwd,
		});
	}

	/// The ghost text after `text` is looked at.
	fn ghost(text: &str) -> String {
		let mut completion = Completion::default();
		let composer = composer(text);
		let commands = [("review".to_owned(), "Review a file".to_owned())];
		look(&mut completion, &composer, &commands, &agent(), Path::new("/"));
		completion.ghost(&composer)
	}

	#[test]
	fn a_chosen_command_ghosts_its_input_hint_until_an_argument_is_typed() {
		assert_eq!(ghost("/review "), "file to review");
		assert_eq!(ghost("/review a"), "");
		assert_eq!(ghost("/compact "), "", "no input, no hint");
		assert_eq!(ghost("/review"), " ", "the list's own ghost while typing the name");
	}

	#[test]
	fn a_dashed_skill_name_finds_its_namespaced_command_and_late_commands_reopen_the_list() {
		let mut completion = Completion::default();
		let composer = composer("/ck-co");
		look(&mut completion, &composer, &[], &[], Path::new("/"));
		assert!(!completion.is_open(), "the agent listed nothing yet");
		let commands =
			[("ck:cook".to_owned(), "Cook".to_owned()), ("cost".to_owned(), String::new())];
		completion.commands_changed();
		look(&mut completion, &composer, &commands, &[], Path::new("/"));
		assert_eq!(completion.rows.first().map(|r| r.label.as_str()), Some("ck:cook"));
	}

	#[test]
	fn accepting_a_file_with_spaces_mentions_only_the_selected_file() {
		let dir = tempfile::tempdir().unwrap();
		let root = dir.path();
		std::fs::write(root.join("a.mp3"), b"audio").unwrap();
		std::fs::write(root.join("a.mp3 notes.pdf"), b"%PDF").unwrap();
		let mut composer = composer("see @notes");
		let mut completion = Completion::default();
		look(&mut completion, &composer, &[], &[], root);
		assert!(completion.key_press(&Key::named("tab"), &mut composer));
		let prompt =
			crate::prompt::build(&composer.text, root, Vec::new(), &acp::PromptCapabilities::new());
		assert!(matches!(prompt.media.as_slice(), [file] if file.name == "a.mp3 notes.pdf"));
	}

	#[test]
	fn accepting_the_row_leads_to_the_hint() {
		let mut completion = Completion::default();
		let mut composer = composer("/rev");
		let commands = [("review".to_owned(), "Review a file".to_owned())];
		let agent = agent();
		look(&mut completion, &composer, &commands, &agent, Path::new("/"));
		assert!(completion.key_press(&Key::named("tab"), &mut composer));
		assert_eq!(composer.text, "/review ");
		look(&mut completion, &composer, &commands, &agent, Path::new("/"));
		assert_eq!(completion.ghost(&composer), "file to review");
	}

	/// A chat in a folder with `src/feature.ts` whose plugins complete `$` and
	/// `@`, as the test answers for them.
	struct Asked {
		completion: Completion,
		composer:   Composer,
		files:      Files,
		plugins:    Plugins,
		asks:       flume::Receiver<(u64, Ask)>,
		dir:        tempfile::TempDir,
	}

	impl Asked {
		fn new() -> Self {
			let dir = tempfile::tempdir().unwrap();
			std::fs::create_dir(dir.path().join("src")).unwrap();
			std::fs::write(dir.path().join("src/feature.ts"), b"").unwrap();
			let (tell, news) = flume::unbounded();
			let (send, asks) = flume::unbounded();
			tell.send(News::Triggers(vec!['$', '@'])).unwrap();
			let mut plugins = Plugins::new(Some(Suggester {
				send: Box::new(move |id, ask| send.send((id, ask)).unwrap()),
				news,
			}));
			assert_eq!(plugins.answer(), None);
			Self {
				completion: Completion::default(),
				composer: composer(""),
				files: Files::default(),
				plugins,
				asks,
				dir,
			}
		}

		/// The draft reads `text`, the caret at its end; what is asked.
		fn write(&mut self, text: &str) -> Option<(u64, Ask)> {
			self.composer.set(text, None);
			self.completion.update(&self.composer, &mut Sources {
				commands: &[],
				agent:    "pi",
				listed:   &agent(),
				files:    &mut self.files,
				plugins:  &mut self.plugins,
				cwd:      self.dir.path(),
			});
			self.asks.try_recv().ok()
		}

		fn answer(&mut self, id: u64, rows: Option<Vec<Suggestion>>) -> bool {
			self
				.completion
				.answer(id, rows, &mut self.files, self.dir.path())
		}

		fn labels(&self) -> Vec<&str> {
			self
				.completion
				.rows
				.iter()
				.map(|r| r.label.as_str())
				.collect()
		}
	}

	/// The row that puts `with` in, shown as `label`.
	fn row(with: With, label: Option<&str>) -> Suggestion {
		Suggestion { with, label: label.map(str::to_owned), detail: None, icon: None }
	}

	#[test]
	fn a_plugin_completes_its_trigger_inside_a_message_on_any_line() {
		let mut chat = Asked::new();
		let (id, ask) = chat.write("Look\nPlease use $rev").expect("asked");
		assert_eq!((ask.trigger, ask.query.as_str(), ask.agent.as_str()), ('$', "rev", "pi"));
		assert_eq!(ask.commands[0].name, "review");
		let skill = row(With::Insert("/skill:code-review".to_owned()), Some("code-review"));
		assert!(chat.answer(id, Some(vec![skill])));
		assert_eq!(chat.labels(), ["code-review"]);
		assert!(
			chat
				.completion
				.key_press(&Key::named("enter"), &mut chat.composer)
		);
		assert_eq!(chat.composer.text, "Look\nPlease use /skill:code-review ");
		assert!(chat.write("costs US$20").is_none(), "no word starts there");
	}

	#[test]
	fn a_plugins_files_keep_its_order_and_are_quoted_as_the_chats_own() {
		let mut chat = Asked::new();
		let (id, _) = chat.write("Check @feautre").expect("asked");
		let paths = ["src/feature.ts", "a feature.md"].map(|p| row(With::Path(p.to_owned()), None));
		chat.answer(id, Some(paths.to_vec()));
		assert_eq!(chat.labels(), ["src/feature.ts", "a feature.md"], "typo and all");
		chat
			.completion
			.key_press(&Key::named("down"), &mut chat.composer);
		chat
			.completion
			.key_press(&Key::named("tab"), &mut chat.composer);
		assert_eq!(chat.composer.text, "Check @'a feature.md' ");
	}

	#[test]
	fn a_word_the_plugin_leaves_gets_the_chats_files_and_other_triggers_nothing() {
		let mut chat = Asked::new();
		let (id, _) = chat.write("Check @feat").expect("asked");
		assert!(!chat.completion.is_open(), "the plugin goes first");
		chat.answer(id, None);
		assert_eq!(chat.labels(), ["src/feature.ts"]);
		let (id, _) = chat.write("echo $HOME").expect("asked");
		assert!(!chat.completion.is_open(), "another word's rows go");
		chat.answer(id, None);
		assert!(!chat.completion.is_open());
		assert!(
			!chat
				.completion
				.key_press(&Key::named("enter"), &mut chat.composer),
			"Enter sends the draft"
		);
		assert_eq!(chat.composer.text, "echo $HOME");
	}

	#[test]
	fn late_answers_are_dropped_and_shown_rows_can_be_taken_while_the_next_come() {
		let mut chat = Asked::new();
		let rows = |name: &str| Some(vec![row(With::Insert(format!("${name}")), None)]);
		let (first, _) = chat.write("$r").expect("asked");
		let (second, _) = chat.write("$re").expect("asked");
		assert!(!chat.answer(first, rows("old")), "the draft moved on");
		assert!(chat.answer(second, rows("review")));
		let (third, _) = chat.write("$rev").expect("asked");
		assert_eq!(chat.labels(), ["$review"], "no flicker between keys");
		chat
			.completion
			.key_press(&Key::named("tab"), &mut chat.composer);
		assert_eq!(chat.composer.text, "$review ");
		assert!(!chat.answer(third, rows("late")), "taken already");

		let (id, _) = chat.write("again $re").expect("asked");
		chat.completion.dismiss();
		assert!(!chat.answer(id, rows("late")), "Esc closed it");
		assert!(!chat.completion.is_open());
	}
}
