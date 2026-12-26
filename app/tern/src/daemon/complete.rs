//! An ACP chat's way to the plugins' completions (`tern.chat.complete`): a
//! connection of its own to the pane's daemon, speaking the JSON script
//! protocol's triggers and complete ops (`daemon/json.rs`).
//!
//! One thread serves the chat's asks and what a reader thread hears. While no
//! daemon answers (it restarts, or is too old for the ops) the chat hears of
//! no triggers and completes on its own; the connection is tried again.

use std::{
	io,
	net::Shutdown,
	path::{Path, PathBuf},
	time::{Duration, Instant},
};

use flume::{Receiver, RecvTimeoutError, Sender};
use serde::{Deserialize, Serialize};
use serde_json::json;
use stencil_thread::{Builder, Qos, Wake};
use tern_acpchat::suggest::{Ask, News, Suggester, Suggestion};

use super::{
	transport::{self, Stream},
	wire::{frame, read_frame, write_frame},
};

/// How long a plugin has to answer before the chat completes on its own.
const ANSWER: Duration = Duration::from_secs(1);
/// How long the daemon has to take a frame.
const WRITE: Duration = Duration::from_secs(10);
/// The wait before the first and the longest before a later try to connect
/// again.
const RETRY: [Duration; 2] = [Duration::from_secs(1), Duration::from_mins(1)];
/// The triggers op's id; the chat's asks count from 1.
const TRIGGERS: u64 = 0;

/// What the serving thread wakes for.
enum Event {
	/// The chat asks, under this id.
	Ask(u64, Ask),
	/// The daemon sent a frame.
	Heard(Vec<u8>),
	/// The connection ended.
	Hung,
}

/// What the daemon says, of what this side reads.
#[derive(Deserialize)]
struct Frame {
	/// The op it answers.
	id:       Option<u64>,
	/// The hello's answer.
	welcome:  Option<Welcome>,
	/// The triggers op's answer.
	triggers: Option<Answer<Vec<char>>>,
	/// A complete op's answer.
	complete: Option<Answer<Vec<Suggestion>>>,
}

/// The hello's answer.
#[derive(Deserialize)]
struct Welcome {
	/// The ops the daemon serves.
	#[serde(default)]
	ops: Vec<String>,
}

/// An op's answer.
#[derive(Deserialize)]
struct Answer<T> {
	/// What it brought; an error otherwise.
	ok: Option<T>,
}

/// A complete op.
#[derive(Serialize)]
struct Op<'a> {
	/// The chat's pane.
	pane: u64,
	/// The word and its chat.
	#[serde(flatten)]
	ask:  &'a Ask,
}

/// Reaches the plugins of the daemon on `socket` for the chat in `pane`,
/// waking it with `wake` when they say something; `None` when the serving
/// thread cannot start.
pub fn start(socket: PathBuf, pane: u64, wake: Wake) -> Option<Suggester> {
	let (events, inbox) = flume::unbounded();
	let (tell, news) = flume::unbounded();
	let heard = events.clone();
	Builder::new("acp-complete", Qos::User)
		.spawn(move || {
			Link { pane, inbox, heard, tell, wake, asked: None }.run(&socket);
		})
		.inspect_err(|error| tracing::warn!(%error, "cannot ask plugins for completions"))
		.ok()?;
	let send = Box::new(move |id, ask| {
		let _ = events.send(Event::Ask(id, ask));
	});
	Some(Suggester { send, news })
}

/// The serving thread's state.
struct Link {
	/// The chat's pane.
	pane:  u64,
	/// What it wakes for.
	inbox: Receiver<Event>,
	/// Where a reader thread queues what it hears.
	heard: Sender<Event>,
	/// Where the chat hears.
	tell:  Sender<News>,
	/// Wakes the chat.
	wake:  Wake,
	/// The ask in flight and when the chat stops waiting for it; the chat
	/// takes an answer to its last one only.
	asked: Option<(u64, Instant)>,
}

impl Link {
	/// Serves over one connection after another, until the chat is gone.
	fn run(mut self, socket: &Path) {
		let [first, longest] = RETRY;
		let mut wait = first;
		loop {
			match self.serve(socket) {
				Ok(true) => wait = first,
				Ok(false) => {},
				Err(error) => tracing::debug!(%error, "no completions from the session daemon"),
			}
			self.say(News::Triggers(Vec::new()));
			self.decline();
			if !self.rest(wait) {
				return;
			}
			wait = (wait * 2).min(longest);
		}
	}

	/// Declines what the chat still asks for `wait`; false once it is gone.
	fn rest(&self, wait: Duration) -> bool {
		let until = Instant::now() + wait;
		loop {
			match self.inbox.recv_deadline(until) {
				Ok(Event::Ask(id, _)) => self.say(News::Answer(id, None)),
				Ok(_) => {},
				Err(RecvTimeoutError::Timeout) => return !self.tell.is_disconnected(),
				Err(RecvTimeoutError::Disconnected) => return false,
			}
		}
	}

	/// Serves over a connection to the daemon on `socket` until it ends;
	/// whether it was one that completes.
	fn serve(&mut self, socket: &Path) -> io::Result<bool> {
		let mut stream = transport::connect(socket)?;
		stream.set_write_timeout(Some(WRITE))?;
		send(&mut stream, &json!({ "hello": {} }))?;
		let mut reader = stream.try_clone()?;
		let heard = self.heard.clone();
		Builder::new("acp-complete-read", Qos::User).spawn(move || {
			while let Ok(payload) = read_frame(&mut reader) {
				if heard.send(Event::Heard(payload)).is_err() {
					return;
				}
			}
			let _ = heard.send(Event::Hung);
		})?;
		let served = self.converse(&mut stream);
		if served.is_err() {
			// The reader ends too, and says so before the next one starts.
			let _ = stream.shutdown(Shutdown::Both);
			loop {
				match self.inbox.recv() {
					Ok(Event::Ask(id, _)) => self.say(News::Answer(id, None)),
					Ok(Event::Heard(_)) => {},
					Ok(Event::Hung) | Err(_) => break,
				}
			}
		}
		served
	}

	/// Passes asks and answers over `stream` until it ends; whether the
	/// daemon completes.
	fn converse(&mut self, stream: &mut Stream) -> io::Result<bool> {
		let mut completes = false;
		loop {
			let event = match self.asked {
				Some((_, until)) => self.inbox.recv_deadline(until),
				None => self
					.inbox
					.recv()
					.map_err(|_| RecvTimeoutError::Disconnected),
			};
			match event {
				Ok(Event::Ask(id, ask)) => {
					self.asked = Some((id, Instant::now() + ANSWER));
					let op = Op { pane: self.pane, ask: &ask };
					send(stream, &json!({ "id": id, "complete": op }))?;
				},
				Ok(Event::Heard(payload)) => match serde_json::from_slice::<Frame>(&payload) {
					Ok(Frame { welcome: Some(welcome), .. }) => {
						completes = welcome.ops.iter().any(|op| op == "complete");
						if completes {
							send(stream, &json!({ "id": TRIGGERS, "triggers": {} }))?;
						}
					},
					Ok(Frame { triggers: Some(triggers), .. }) => {
						self.say(News::Triggers(triggers.ok.unwrap_or_default()));
					},
					Ok(Frame { id: Some(id), complete: Some(answer), .. }) => {
						if self.asked.take_if(|(asked, _)| *asked == id).is_some() {
							self.say(News::Answer(id, answer.ok));
						}
					},
					Ok(_) => {},
					Err(error) => {
						tracing::warn!(%error, "unreadable completions from the session daemon");
						self.decline();
					},
				},
				Ok(Event::Hung) | Err(RecvTimeoutError::Disconnected) => return Ok(completes),
				Err(RecvTimeoutError::Timeout) => {
					tracing::debug!("a plugin took too long to complete");
					self.decline();
				},
			}
		}
	}

	/// Tells the chat to complete the ask in flight itself.
	fn decline(&mut self) {
		if let Some((id, _)) = self.asked.take() {
			self.say(News::Answer(id, None));
		}
	}

	/// Tells the chat `news`.
	fn say(&self, news: News) {
		if self.tell.send(news).is_ok() {
			self.wake.wake();
		}
	}
}

/// Sends `message` as one frame.
fn send(stream: &mut Stream, message: &serde_json::Value) -> io::Result<()> {
	write_frame(stream, &frame(message.to_string().as_bytes())?)
}
