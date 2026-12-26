//! `tern.chat.complete`: suggestions for the word at the caret of an agent
//! chat's composer.
//!
//! A handler hears one question at a time and answers it by returning its
//! rows, or later through `ev:reply` (after a process or a timer). `false`
//! leaves the word to Tern's own completion; so does a handler that fails.
//! The chat stops waiting on its own.

use std::{cell::Cell, rc::Rc};

use mlua::{Function, Lua, Table, Value};
use serde::Serialize;
use serde_json::Value as Json;
use stencil_i18n::tr;

use super::{Answer, HostState, Target, Worker};
use crate::{api::json::from_json, vm::Vm};

/// Most rows one answer keeps.
const ROWS: usize = 50;

/// One row as the chat reads it.
#[derive(Serialize)]
struct Row {
	/// The text that takes the word's place.
	#[serde(skip_serializing_if = "Option::is_none")]
	insert: Option<String>,
	/// The file it mentions instead; the chat quotes it.
	#[serde(skip_serializing_if = "Option::is_none")]
	path:   Option<String>,
	/// What the row shows, when not the text or path itself.
	#[serde(skip_serializing_if = "Option::is_none")]
	label:  Option<String>,
	/// A dim second column.
	#[serde(skip_serializing_if = "Option::is_none")]
	detail: Option<String>,
	/// Its icon's name.
	#[serde(skip_serializing_if = "Option::is_none")]
	icon:   Option<String>,
}

/// Installs `tern.chat` on `tern`.
pub(super) fn install(lua: &Lua, tern: &Table, host: &Rc<HostState>) -> mlua::Result<()> {
	let chat = lua.create_table()?;
	let h = Rc::clone(host);
	chat.set(
		"complete",
		lua.create_function(move |_, (trigger, f): (String, Option<Function>)| {
			let trigger = self::trigger(&trigger)?;
			let mut completers = h.completers.borrow_mut();
			match f {
				Some(f) => completers.insert(trigger, f),
				None => completers.remove(&trigger),
			};
			h.completers_due.set(true);
			Ok(())
		})?,
	)?;
	tern.set("chat", chat)
}

/// The trigger `text` names: one ASCII punctuation character other than `/`,
/// which opens Tern's and the agent's commands.
fn trigger(text: &str) -> mlua::Result<char> {
	let mut chars = text.chars();
	match (chars.next(), chars.next()) {
		(Some(c), None) if c.is_ascii_punctuation() && c != '/' => Ok(c),
		_ => Err(mlua::Error::runtime(tr!("chat.trigger", trigger = format!("{text:?}")))),
	}
}

/// A handler's answer `value` as the chat reads it: its rows' JSON, at most
/// [`ROWS`]; `None` for `false`.
fn rows(lua: &Lua, value: &Value) -> mlua::Result<Option<String>> {
	let list = match value {
		Value::Boolean(false) => return Ok(None),
		Value::Table(list) => list,
		other => {
			return Err(mlua::Error::runtime(tr!("chat.rows", kind = other.type_name())));
		},
	};
	let rows = list
		.sequence_values::<Table>()
		.take(ROWS)
		.enumerate()
		.map(|(at, row)| self::row(lua, at + 1, &row?))
		.collect::<mlua::Result<Vec<Row>>>()?;
	serde_json::to_string(&rows)
		.map(Some)
		.map_err(mlua::Error::external)
}

/// Row `at` of an answer.
fn row(lua: &Lua, at: usize, row: &Table) -> mlua::Result<Row> {
	let fail = |reason: String| mlua::Error::runtime(tr!("chat.row", at = at, reason = reason));
	let text = |key: &str| -> mlua::Result<Option<String>> {
		let text = row
			.get::<Option<String>>(key)?
			.filter(|s| !s.trim().is_empty());
		if text
			.as_ref()
			.is_some_and(|s| s.chars().any(char::is_control))
		{
			return Err(fail(tr!("chat.control", field = key)));
		}
		Ok(text)
	};
	let (insert, path) = (text("insert")?, text("path")?);
	if insert.is_some() == path.is_some() {
		return Err(fail(tr!("chat.insert_or_path").into_owned()));
	}
	let icon = text("icon")?
		.map(|name| {
			Vm::icon(lua, name.trim()).ok_or_else(|| fail(tr!("widget.icon", name = name.as_str())))
		})
		.transpose()?;
	Ok(Row { insert, path, label: text("label")?, detail: text("detail")?, icon })
}

impl Answer {
	/// Answers with the rows in `value`; what is wrong with them otherwise,
	/// having declined.
	fn give_rows(&self, lua: &Lua, value: &Value) -> mlua::Result<()> {
		match rows(lua, value) {
			Ok(rows) => {
				self.give(rows.ok_or_else(|| String::from("the plugin declined")));
				Ok(())
			},
			Err(error) => {
				self.give(Err(error.to_string()));
				Err(error)
			},
		}
	}
}

impl Worker {
	/// Tells the runtime which triggers the plugin completes, once after
	/// loading and when they changed since. A retired worker's are its
	/// successor's to tell.
	pub(super) fn publish_completers(&self) {
		if self.retired || !self.host.completers_due.replace(false) {
			return;
		}
		let triggers = self.host.completers.borrow().keys().copied().collect();
		self
			.shared
			.set_triggers(&self.plugin, self.serial, triggers);
	}

	/// Runs the handler of `trigger` on `ask`, a chat's question under call
	/// `ticket` of connection `conn`, its failures going to the chat's pane.
	pub(super) fn complete(&self, conn: u64, ticket: u64, trigger: char, ask: &Json) {
		let answer = Answer {
			shared: self.shared.clone(),
			conn: Some(conn),
			ticket,
			given: Rc::new(Cell::new(false)),
		};
		let Some(f) = self.host.completers.borrow().get(&trigger).cloned() else {
			return answer.give(Err(format!("plugin {} doesn't complete {trigger}", self.plugin)));
		};
		let target = ask["pane"].as_u64().map_or(Target::All, Target::Pane);
		let lua = self.vm.lua();
		let made = (|| {
			let ev = from_json(lua, ask)?;
			if let Value::Table(ev) = &ev {
				let later = answer.clone();
				ev.set(
					"reply",
					lua.create_function(move |lua, (_ev, value): (Value, Value)| {
						later.give_rows(lua, &value)
					})?,
				)?;
			}
			Ok::<_, mlua::Error>(ev)
		})();
		let ev = match made {
			Ok(ev) => ev,
			Err(error) => return answer.give(Err(error.to_string())),
		};
		match self.call::<Value>("chat.complete", target.clone(), &f, ev) {
			Some(Value::Nil) => {},
			Some(value) => {
				if let Err(error) = answer.give_rows(lua, &value) {
					self.bad_value("chat.complete", &error.to_string(), target);
				}
			},
			None => answer.give(Err(String::from("the handler failed"))),
		}
	}
}
