//! The JSON script protocol: how a program that does not link Tern (omp)
//! drives browser blocks, forks itself into a block of its own, gets the
//! Stencil account's access tokens and asks plugins what completes a word
//! over the daemon's socket (see the [module docs](super#browser-automation)),
//! without Tern's protobuf schema.
//!
//! Frames are delimited as on the wire ([`read_frame`]: a
//! little-endian `u32` length), each payload one UTF-8 JSON object. The
//! script greets with `{"hello":{}}` and hears `{"welcome":{"ops":[…]}}`,
//! the ops this daemon serves (a daemon from before `ops` says
//! `{"welcome":{}}` and serves only browser ops). Each op is answered, in
//! any order, under the id it came with, by `{"ok":…}` or
//! `{"error":{"kind","message"}}`:
//!
//! - `{"id":N,"browser":OP}` (`OP` a browser op, `{"op":…}`), answered by
//!   `{"id":N,"browser":ANSWER}`.
//! - `{"id":N,"fork":{"block":B,"dir":"right"|"down","tab":true,"handoff":
//!   TOKEN}}` ([`Fork`]): the chat in block `B` forks its session into a new
//!   block beside it, or with `"tab":true` into a tab of its own right after
//!   `B`'s (a daemon from before `tab` splits instead), which the windows focus
//!   (an ACP chat's new one started with `--handoff TOKEN` when the op names
//!   one); answered by `{"id":N,"fork":{"ok":{"block":NEW}}}`, with `"tab":TAB`
//!   beside `block` when it opened tab `TAB` ([`Forked`]), or an error of a
//!   [`ForkError`] kind.
//! - `{"id":N,"stencil":{}}`: an access token for Stencil services, of the
//!   account the windows of this machine signed in to (`server/stencil.rs`);
//!   answered by `{"id":N,"stencil":{"ok":{"token":T,"expires":E}}}`
//!   ([`Bearer`]), or an error of a [`NoToken`] kind.
//! - `{"id":N,"triggers":{}}`: the characters this machine's plugins complete
//!   words after (`tern.chat.complete`); answered by
//!   `{"id":N,"triggers":{"ok":["$","@"]}}` now and again, under the same id,
//!   whenever they change.
//! - `{"id":N,"complete":{"trigger":"@","query":Q,…}}` ([`Complete`]): what
//!   completes the word `@Q`, asked of the plugin with that trigger, whose
//!   handler hears the op as it is; answered by
//!   `{"id":N,"complete":{"ok":ROWS}}`, or an error of kind `declined` when no
//!   plugin has rows for it. A plugin that never answers leaves it unanswered.
//!
//! Members and message kinds a side does not know are skipped; a frame
//! that is no such object ends the connection. A JSON script is a
//! [`ClientKind::Cli`] client of the first window's key.
//!
//! A connection's first frame picks its protocol ([`opens`]): a JSON object
//! starts with `{`, which no protobuf `Request` does (0x7B would be field 15
//! opening a group, which proto3 never writes). The network service and
//! `tern web serve` open every connection with the protobuf hello they
//! stamp, so a remote client never speaks this protocol and never passes for
//! a local script.
//!
//! # Example
//! ```text
//! → {"hello":{}}
//! ← {"welcome":{"ops":["browser","fork","stencil","triggers","complete"]}}
//! → {"id":1,"browser":{"op":"open","owner":3,"url":"https://example.com"}}
//! ← {"id":1,"browser":{"ok":{"block":12,"url":"https://example.com/"}}}
//! → {"id":2,"fork":{"block":3}}
//! ← {"id":2,"fork":{"ok":{"block":13}}}
//! → {"id":3,"fork":{"block":3,"tab":true}}
//! ← {"id":3,"fork":{"ok":{"block":15,"tab":16}}}
//! → {"id":4,"stencil":{}}
//! ← {"id":4,"stencil":{"ok":{"token":"eyJ…","expires":1764770400}}}
//! ```
//!
//! [`ClientKind::Cli`]: super::wire::ClientKind::Cli
//! [`read_frame`]: super::wire::read_frame

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, value::RawValue};

use super::wire::{DecodeError, Reply};
use crate::layout::Axis;

/// Whether `payload`, a connection's first frame, opens a JSON script's
/// conversation rather than a protobuf one.
pub(super) fn opens(payload: &[u8]) -> bool {
	payload.first() == Some(&b'{')
}

/// What a JSON script says.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Message {
	/// `{"hello":…}`: greet it.
	Hello,
	/// `{"id":…,"browser":…}`: the browser op `json` under the script's `id`.
	Browser {
		/// The script's id for the answer.
		id:   u64,
		/// The op, verbatim.
		json: String,
	},
	/// `{"id":…,"fork":…}`: the fork op under the script's `id`.
	Fork {
		/// The script's id for the answer.
		id: u64,
		/// The op, or what is wrong with it (answered `invalid`).
		op: Result<Fork, String>,
	},
	/// `{"id":…,"stencil":…}`: an access token, under the script's `id`.
	Stencil {
		/// The script's id for the answer.
		id: u64,
	},
	/// `{"id":…,"triggers":…}`: the plugins' completion triggers, now and as
	/// they change, under the script's `id`.
	Triggers {
		/// The script's id for the answers.
		id: u64,
	},
	/// `{"id":…,"complete":…}`: the complete op under the script's `id`.
	Complete {
		/// The script's id for the answer.
		id: u64,
		/// The op, or what is wrong with it (answered `declined`).
		op: Result<Complete, String>,
	},
}

/// A complete op: which rows complete the word an agent chat's caret is in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Complete {
	/// The character the word starts with (`trigger`).
	pub(super) trigger: char,
	/// The whole op, as the plugin's handler hears it.
	pub(super) ask:     Value,
}

impl Complete {
	/// The complete op `json`.
	fn parse(json: &str) -> Result<Self, String> {
		let ask: Map<String, Value> =
			serde_json::from_str(json).map_err(|error| format!("not a complete op: {error}"))?;
		let mut trigger = ask
			.get("trigger")
			.and_then(Value::as_str)
			.unwrap_or_default()
			.chars();
		match (trigger.next(), trigger.next()) {
			(Some(trigger), None) => Ok(Self { trigger, ask: Value::Object(ask) }),
			_ => Err(String::from("not a complete op: `trigger` must be one character")),
		}
	}
}

/// A fork op: block `block`'s chat goes on in a block of its own beside it,
/// with a fork of its session (`omp --fork`, `tern acp --fork`).
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub(super) struct Fork {
	/// The block whose chat forks (the `TERN_PANE` it runs in).
	pub(super) block:   u64,
	/// Where the new block goes beside `block`, unless [`Self::tab`].
	#[serde(default)]
	pub(super) dir:     Beside,
	/// The new block goes into a tab of its own right after `block`'s
	/// instead.
	#[serde(default)]
	pub(super) tab:     bool,
	/// The handoff an ACP chat's fork left for the chat it opens
	/// ([`super::state::handoff_token`]), which that chat gets as
	/// `--handoff TOKEN`.
	#[serde(default)]
	pub(super) handoff: Option<String>,
}

/// Where a fork op's new block goes, beside the block it forks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Beside {
	/// To its right (`"right"`).
	#[default]
	Right,
	/// Below it (`"down"`).
	Down,
}

impl Beside {
	/// The axis of the split that puts the new block there.
	pub(super) const fn axis(self) -> Axis {
		match self {
			Self::Right => Axis::Row,
			Self::Down => Axis::Column,
		}
	}
}

/// Where a fork op's new block went: its answer's `ok`.
#[derive(Debug, PartialEq, Eq, Serialize)]
pub(super) struct Forked {
	/// The new block.
	pub(super) block: u64,
	/// The tab opened for it ([`Fork::tab`]); `None` beside the block it
	/// forks.
	#[serde(skip_serializing_if = "Option::is_none")]
	pub(super) tab:   Option<u64>,
}

/// Why a fork op failed; [`Self::kind`] is its answer's `error.kind`.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum ForkError {
	/// `invalid`: the op does not parse.
	Invalid(String),
	/// `not_found`: no such block, or no structure holds it in a tab.
	NotFound(u64),
	/// `not_agent`: the block runs no omp that reported a session file
	/// still on disk, nor an ACP chat that reported its session.
	NotAgent(u64),
	/// `unsupported`: the block floats as a picture in picture, or its shell
	/// is one Tern cannot hand the session to.
	Unsupported(&'static str),
	/// `failed`: the new block's program could not start.
	Failed(String),
}

impl ForkError {
	/// The answer's `error.kind`.
	const fn kind(&self) -> &'static str {
		match self {
			Self::Invalid(_) => "invalid",
			Self::NotFound(_) => "not_found",
			Self::NotAgent(_) => "not_agent",
			Self::Unsupported(_) => "unsupported",
			Self::Failed(_) => "failed",
		}
	}

	/// The answer's `error.message`.
	fn message(&self) -> String {
		match self {
			Self::Invalid(why) => format!("not a fork op: {why}"),
			Self::NotFound(block) => format!("no tab holds block {block}"),
			Self::NotAgent(block) => format!("block {block} runs no chat with a session"),
			Self::Unsupported(why) => (*why).to_owned(),
			Self::Failed(error) => format!("the fork could not start: {error}"),
		}
	}
}

/// A stencil op's answer's `ok`: an access token for Stencil services.
#[derive(Debug, PartialEq, Eq, Serialize)]
pub(super) struct Bearer {
	/// The token, sent as `Authorization: Bearer …`.
	pub(super) token:   String,
	/// When it expires, in Unix seconds.
	pub(super) expires: u64,
}

/// Why a stencil op brought no token; [`Self::kind`] is its answer's
/// `error.kind`, the text its `error.message`.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum NoToken {
	/// `signed_out`: Tern is signed out of Stencil here.
	SignedOut(String),
	/// `failed`: the session could not be read or refreshed now (offline,
	/// the issuer down, another Tern refreshing it); asking later may work.
	Failed(String),
}

impl NoToken {
	/// The answer's `error.kind`.
	const fn kind(&self) -> &'static str {
		match self {
			Self::SignedOut(_) => "signed_out",
			Self::Failed(_) => "failed",
		}
	}

	/// The answer's `error.message`.
	fn message(&self) -> &str {
		match self {
			Self::SignedOut(message) | Self::Failed(message) => message,
		}
	}
}

/// A frame's members this build reads.
#[derive(Deserialize)]
struct Frame<'a> {
	/// The id an op's answer repeats.
	id:       Option<u64>,
	/// A hello.
	#[serde(borrow)]
	hello:    Option<&'a RawValue>,
	/// A browser op.
	#[serde(borrow)]
	browser:  Option<&'a RawValue>,
	/// A fork op.
	#[serde(borrow)]
	fork:     Option<&'a RawValue>,
	/// A stencil op.
	#[serde(borrow)]
	stencil:  Option<&'a RawValue>,
	/// A triggers op.
	#[serde(borrow)]
	triggers: Option<&'a RawValue>,
	/// A complete op.
	#[serde(borrow)]
	complete: Option<&'a RawValue>,
}

/// A JSON script's frame `payload`.
///
/// # Errors
/// [`DecodeError::Malformed`] when it is not a JSON object, or carries an
/// op without an id; [`DecodeError::Unknown`] when it says nothing this
/// build knows.
pub(super) fn decode(payload: &[u8]) -> Result<Message, DecodeError> {
	if !opens(payload) {
		return Err(DecodeError::Malformed);
	}
	let frame: Frame<'_> = serde_json::from_slice(payload).map_err(|_| DecodeError::Malformed)?;
	match frame {
		Frame { hello: Some(_), .. } => Ok(Message::Hello),
		Frame { browser: Some(op), id: Some(id), .. } => {
			Ok(Message::Browser { id, json: op.get().to_owned() })
		},
		Frame { fork: Some(op), id: Some(id), .. } => Ok(Message::Fork {
			id,
			op: serde_json::from_str(op.get()).map_err(|error| error.to_string()),
		}),
		Frame { stencil: Some(_), id: Some(id), .. } => Ok(Message::Stencil { id }),
		Frame { triggers: Some(_), id: Some(id), .. } => Ok(Message::Triggers { id }),
		Frame { complete: Some(op), id: Some(id), .. } => {
			Ok(Message::Complete { id, op: Complete::parse(op.get()) })
		},
		Frame { browser: Some(_), id: None, .. }
		| Frame { fork: Some(_), id: None, .. }
		| Frame { stencil: Some(_), id: None, .. }
		| Frame { triggers: Some(_), id: None, .. }
		| Frame { complete: Some(_), id: None, .. } => Err(DecodeError::Malformed),
		Frame { .. } => Err(DecodeError::Unknown),
	}
}

/// `reply` as a JSON script's frame payload: its welcome and its browser and
/// complete answers (`None` for any other reply; fork answers are
/// [`fork_answer`]s).
pub(super) fn encode(reply: &Reply) -> Option<Vec<u8>> {
	match reply {
		Reply::Welcome { .. } => {
			Some(br#"{"welcome":{"ops":["browser","fork","stencil","triggers","complete"]}}"#.to_vec())
		},
		// Every answer the relay hands on is JSON (`Relay::answer`).
		Reply::Browser { id, json } => {
			Some(format!(r#"{{"id":{id},"browser":{json}}}"#).into_bytes())
		},
		// A script messages no plugin: this answers its complete op, with the
		// rows' JSON (`tern_plugins::host::Runtime::complete`).
		Reply::PluginAnswer { ticket, ok: true, value } => {
			Some(format!(r#"{{"id":{ticket},"complete":{{"ok":{value}}}}}"#).into_bytes())
		},
		Reply::PluginAnswer { ticket, ok: false, value } => Some(
			serde_json::json!({
				"id": ticket,
				"complete": { "error": { "kind": "declined", "message": value } },
			})
			.to_string()
			.into_bytes(),
		),
		_ => None,
	}
}

/// The frame payload answering triggers op `id`: `triggers` are what the
/// plugins complete words after now.
pub(super) fn triggers_answer(id: u64, triggers: &[char]) -> Vec<u8> {
	serde_json::json!({ "id": id, "triggers": { "ok": triggers } })
		.to_string()
		.into_bytes()
}

/// The frame payload answering fork op `id`: where the new block went, or
/// why there is none.
pub(super) fn fork_answer(id: u64, answer: &Result<Forked, ForkError>) -> Vec<u8> {
	let answer = match answer {
		Ok(forked) => serde_json::json!({ "ok": forked }),
		Err(error) => {
			serde_json::json!({ "error": { "kind": error.kind(), "message": error.message() } })
		},
	};
	serde_json::json!({ "id": id, "fork": answer })
		.to_string()
		.into_bytes()
}

/// The frame payload answering stencil op `id`: the token, or why there is
/// none.
pub(super) fn stencil_answer(id: u64, answer: &Result<Bearer, NoToken>) -> Vec<u8> {
	let answer = match answer {
		Ok(bearer) => serde_json::json!({ "ok": bearer }),
		Err(error) => {
			serde_json::json!({ "error": { "kind": error.kind(), "message": error.message() } })
		},
	};
	serde_json::json!({ "id": id, "stencil": answer })
		.to_string()
		.into_bytes()
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn frames_decode_to_what_they_say_and_only_objects_with_an_op_id_pass() {
		assert_eq!(decode(br#"{"hello":{},"from":"omp"}"#), Ok(Message::Hello));
		assert_eq!(
			decode(br#"{"id":7,"browser":{"op":"state", "block":3}}"#),
			Ok(Message::Browser { id: 7, json: String::from(r#"{"op":"state", "block":3}"#) }),
			"the op passes verbatim"
		);
		assert_eq!(decode(br#"{"id":9,"stencil":{}}"#), Ok(Message::Stencil { id: 9 }));
		// A newer script's message kind is skipped.
		assert_eq!(decode(br#"{"id":8,"capture":{}}"#), Err(DecodeError::Unknown));
		for broken in [
			&br#"{"browser":{"op":"state"}}"#[..],
			br#"{"fork":{"block":3}}"#,
			br#"{"stencil":{}}"#,
			br#"{"triggers":{}}"#,
			br#"{"complete":{"trigger":"@"}}"#,
			br#"{"id":-1,"browser":{}}"#,
			br#"{"id":1,"browser":"#,
			b"[7,null,{}]",
			b"",
		] {
			assert_eq!(
				decode(broken),
				Err(DecodeError::Malformed),
				"{}",
				String::from_utf8_lossy(broken)
			);
		}
	}

	#[test]
	fn a_complete_op_reaches_the_plugin_whole_and_needs_a_one_character_trigger() {
		let complete = |payload: &[u8]| match decode(payload) {
			Ok(Message::Complete { id: 4, op }) => op,
			other => panic!("not complete 4: {other:?}"),
		};
		let op =
			complete(br#"{"id":4,"complete":{"trigger":"$","query":"rev","new":1}}"#).expect("parses");
		assert_eq!(op.trigger, '$');
		assert_eq!(op.ask, serde_json::json!({"trigger": "$", "query": "rev", "new": 1}));
		for bad in [
			&br#"{"id":4,"complete":{"query":"rev"}}"#[..],
			br#"{"id":4,"complete":{"trigger":"$$"}}"#,
			br#"{"id":4,"complete":["$"]}"#,
		] {
			assert!(complete(bad).is_err(), "{}", String::from_utf8_lossy(bad));
		}
	}

	#[test]
	fn a_fork_op_goes_right_unless_it_says_down_or_tab_and_a_bad_one_is_answered() {
		let fork = |payload: &[u8]| match decode(payload) {
			Ok(Message::Fork { id: 4, op }) => op,
			other => panic!("not fork 4: {other:?}"),
		};
		let right = fork(br#"{"id":4,"fork":{"block":3,"from":"omp"}}"#).expect("parses");
		assert_eq!((right.block, right.dir.axis()), (3, Axis::Row));
		let down = fork(br#"{"id":4,"fork":{"block":3,"dir":"down"}}"#).expect("parses");
		assert_eq!((down.dir.axis(), down.handoff), (Axis::Column, None));
		let handed = fork(br#"{"id":4,"fork":{"block":3,"handoff":"12-3-0"}}"#).expect("parses");
		assert_eq!((handed.handoff.as_deref(), handed.tab), (Some("12-3-0"), false));
		assert!(
			fork(br#"{"id":4,"fork":{"block":3,"tab":true}}"#)
				.expect("parses")
				.tab
		);
		// A bad op still has an id to answer under.
		for bad in [
			&br#"{"id":4,"fork":{"block":3,"dir":"left"}}"#[..],
			br#"{"id":4,"fork":{"block":"3"}}"#,
			br#"{"id":4,"fork":{}}"#,
		] {
			assert!(fork(bad).is_err(), "{}", String::from_utf8_lossy(bad));
		}
	}
}
