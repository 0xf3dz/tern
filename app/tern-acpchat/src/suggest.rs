//! What Tern's plugins suggest for the word at the composer's caret.
//!
//! The chat asks ([`Suggester::ask`]) about a word starting with one of the
//! plugins' triggers and goes on; the answer comes with a wake
//! ([`Suggester::news`]) under the ask's id, so one that arrives after the
//! draft moved on is known by it.

use std::path::PathBuf;

use flume::Receiver;
use serde::{Deserialize, Serialize};
use stencil_thread::Wake;

/// A word to complete, and the chat it is written in.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Ask {
	/// The character the word starts with.
	pub trigger:  char,
	/// The word after it, up to the caret.
	pub query:    String,
	/// The agent's id.
	pub agent:    String,
	/// The session's working directory.
	pub cwd:      PathBuf,
	/// What the agent says it runs as `/name`: its commands and skills.
	pub commands: Vec<Command>,
}

/// One of an agent's commands or skills.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Command {
	/// Its name, without the slash.
	pub name:        String,
	/// What the agent says it does.
	pub description: String,
}

/// A row a plugin suggests: what takes the word's place.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Suggestion {
	/// The text or file.
	#[serde(flatten)]
	pub with:   With,
	/// What the row shows instead of it.
	pub label:  Option<String>,
	/// A dim second column.
	pub detail: Option<String>,
	/// Its icon's name.
	pub icon:   Option<String>,
}

/// What takes a word's place.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum With {
	/// This text.
	Insert(String),
	/// A mention of this file, relative to the working directory or absolute.
	Path(String),
}

/// What the plugins say.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum News {
	/// They complete words that start with these characters from now on.
	Triggers(Vec<char>),
	/// The rows for ask `id`, best first; `None` when they leave the word to
	/// the chat.
	Answer(u64, Option<Vec<Suggestion>>),
}

/// The way to the plugins.
pub struct Suggester {
	/// Sends an ask under an id of the chat's.
	pub send: Box<dyn Fn(u64, Ask)>,
	/// What they say, each with a wake.
	pub news: Receiver<News>,
}

/// Reaches the plugins, waking the chat with their news; `None` when it can't.
pub type SuggestHook = Box<dyn FnOnce(Wake) -> Option<Suggester>>;

/// The plugins as the composer's completion asks them; none without a
/// [`Suggester`].
#[derive(Default)]
pub(crate) struct Plugins {
	/// The way to them.
	suggester: Option<Suggester>,
	/// The characters they complete words after.
	triggers:  Vec<char>,
	/// The last ask's id.
	asked:     u64,
}

impl Plugins {
	/// The plugins behind `suggester`.
	pub(crate) const fn new(suggester: Option<Suggester>) -> Self {
		Self { suggester, triggers: Vec::new(), asked: 0 }
	}

	/// The characters they complete words after.
	pub(crate) fn triggers(&self) -> &[char] {
		&self.triggers
	}

	/// Asks them; the id their answer comes under.
	pub(crate) fn ask(&mut self, ask: Ask) -> u64 {
		self.asked += 1;
		if let Some(suggester) = &self.suggester {
			(suggester.send)(self.asked, ask);
		}
		self.asked
	}

	/// Their next answer, taking in the triggers told before it.
	pub(crate) fn answer(&mut self) -> Option<(u64, Option<Vec<Suggestion>>)> {
		loop {
			match self.suggester.as_ref()?.news.try_recv().ok()? {
				News::Triggers(triggers) => self.triggers = triggers,
				News::Answer(id, rows) => return Some((id, rows)),
			}
		}
	}
}
