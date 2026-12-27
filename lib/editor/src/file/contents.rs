//! Markdown heading navigation for a file view, in source and rendered modes.

use stencil_kit::rows::VirtualList;
use stencil_markdown::edit::source::{Heading, headings};
use stencil_ui::{InlineStyle, ScrollBlock};

use super::*;

const ROW: f32 = 28.0;

/// The mounted list and its only in-flight source snapshot.
pub(super) struct Pane {
	root:    NodeId,
	list:    NodeId,
	rows:    VirtualList,
	empty:   NodeId,
	version: Option<u64>,
	job:     Option<(u64, work::Handle<Vec<Entry>>)>,
}

struct Entry {
	heading: Heading,
	depth:   u8,
}

#[derive(Default)]
struct List {
	entries: Vec<Entry>,
	current: Option<usize>,
	cursor:  usize,
}

struct Row {
	list:  NodeId,
	label: NodeId,
}

impl Pane {
	fn mount(ui: &mut UiDocument, parent: NodeId, file: NodeId, row_height: f32) -> Self {
		let mut list = NodeId::default();
		let mut empty = NodeId::default();
		let root = ui!(retain ui, parent =>
			<div class="ed-contents" aria-label={tr!("file_contents.title")} role="navigation">
				<div class="ed-contents-title">{tr!("file_contents.title")}</div>
				<div ref={&mut list} class="ed-contents-list" role="tree" tabindex="0"
					aria-label={tr!("file_contents.title")} />
				<div ref={&mut empty} class="ed-contents-empty" hidden>{tr!("file_contents.empty")}</div>
			</div>
		);
		ui.set_state(list, List::default());
		ui.set_attr(list, "aria-busy", "true");
		let stride = ui.zoom_of(parent).window(row_height);
		let rows = VirtualList::mount(
			ui,
			list,
			stride,
			"",
			"ed-contents-row",
			move |ui, row| {
				ui.set_attr(row, "role", "treeitem");
				let label = ui!(retain ui, row => <span class="ed-contents-label"/>);
				Row { list, label }
			},
			fill,
		);
		ui.set_attr(rows.el, "role", "presentation");
		ui.on(list, EventKind::PointerDown, |_, ev| {
			ev.keep_focus();
			ev.stop();
		});
		ui.on(list, EventKind::Click, move |ui, ev| {
			if let Some(index) = rows.row_at(ui, ev.target) {
				jump(ui, file, index);
			}
		});
		ui.on(list, EventKind::KeyDown, move |ui, ev| list_key(ui, file, list, rows, ev));
		Self { root, list, rows, empty, version: None, job: None }
	}

	/// Publishes only current headings and follows the editor's caret without
	/// taking its focus. A newer edit supersedes an in-flight result.
	pub(super) fn sync(
		&mut self,
		ui: &mut UiDocument,
		doc: &Document,
		head: Option<usize>,
		wake: &Wake,
	) {
		let mut updated = false;
		if let Some((version, job)) = &self.job {
			let mut entries = None;
			if job.drain(|result| entries = Some(result)) {
				if let Some(entries) = entries.filter(|_| *version == doc.version) {
					let n = entries.len();
					ui.set_attr(self.empty, "hidden", n != 0);
					ui.set_attr(self.list, "hidden", n == 0);
					ui.toggle_class(self.root, "empty", n == 0);
					ui.remove_attr(self.list, "aria-busy");
					self.rows.set_len(ui, n);
					if let Some(list) = ui.state_mut::<List>(self.list) {
						list.entries = entries;
						list.cursor = list.cursor.min(n.saturating_sub(1));
					}
					self.version = Some(*version);
					updated = true;
				}
				self.job = None;
			}
		}
		if self.version != Some(doc.version) {
			if self.job.is_none() {
				self.job = Some((doc.version, work::spawn(Read(doc.text.clone()), wake.clone())));
			}
			return;
		}
		let navigating = ui.focused() == Some(self.list);
		let Some(list) = ui.state_mut::<List>(self.list) else {
			return;
		};
		let current = head.and_then(|head| {
			list
				.entries
				.partition_point(|entry| entry.heading.offset <= head)
				.checked_sub(1)
		});
		let old = list.current;
		if !updated && old == current {
			return;
		}
		list.current = current;
		let old_cursor = list.cursor;
		if !navigating {
			list.cursor = current.unwrap_or(0);
		}
		let cursor = (!list.entries.is_empty()).then_some(list.cursor);
		if updated {
			self.rows.refill(ui, fill);
		} else {
			for i in [old, current, Some(old_cursor), cursor]
				.into_iter()
				.flatten()
			{
				mark_at(ui, self.list, self.rows, i);
			}
		}
		if updated || !navigating {
			set_cursor(ui, self.list, self.rows, cursor);
		}
	}
}

struct Read(Rope);

impl work::Task for Read {
	type Out = Vec<Entry>;

	fn run(&mut self, _: &work::Budget, out: &mut Vec<Self::Out>) -> bool {
		let mut levels = [0; 6];
		let mut depth = 0u8;
		let entries = headings(&self.0.to_string())
			.into_iter()
			.map(|heading| {
				while depth != 0 && levels[usize::from(depth - 1)] >= heading.level {
					depth -= 1;
				}
				levels[usize::from(depth)] = heading.level;
				let entry = Entry { heading, depth };
				depth += 1;
				entry
			})
			.collect();
		out.push(entries);
		true
	}
}

fn row_id(list: NodeId, index: usize) -> String {
	format!("contents-{list:?}-{index}")
}

fn fill(ui: &mut UiDocument, node: NodeId, row: &mut Row, index: usize) {
	let Some(list) = ui.state::<List>(row.list) else {
		return;
	};
	let Some(entry) = list.entries.get(index) else {
		return;
	};
	let name = if entry.heading.title.trim().is_empty() {
		tr!("file_contents.untitled")
	} else {
		Cow::Owned(entry.heading.title.clone())
	};
	let depth = entry.depth;
	let current = list.current == Some(index);
	let key = list.cursor == index;
	ui.set_text(row.label, &name);
	ui.set_attr(node, "id", row_id(row.list, index));
	ui.set_attr(node, "aria-level", (depth + 1).to_string());
	ui.set_style(
		row.label,
		InlineStyle::default().with(P::PaddingLeft, 8.0 + 12.0 * f32::from(depth)),
	);
	mark(ui, node, current, key);
}

fn mark_at(ui: &mut UiDocument, list: NodeId, rows: VirtualList, index: usize) {
	if let (Some(node), Some(list)) = (rows.node(ui, index), ui.state::<List>(list)) {
		let current = list.current == Some(index);
		let key = list.cursor == index;
		mark(ui, node, current, key);
	}
}

fn mark(ui: &mut UiDocument, node: NodeId, current: bool, key: bool) {
	ui.set_attr(node, "aria-current", if current { "location" } else { "false" });
	ui.toggle_class(node, "cur", current);
	ui.toggle_class(node, "key", key);
}

fn set_cursor(ui: &mut UiDocument, list: NodeId, rows: VirtualList, cursor: Option<usize>) {
	rows.pin(ui, cursor);
	if let Some(cursor) = cursor {
		ui.set_attr(list, "aria-activedescendant", row_id(list, cursor));
		rows.reveal(ui, cursor, ScrollBlock::Nearest);
	} else {
		ui.remove_attr(list, "aria-activedescendant");
	}
}

fn list_key(ui: &mut UiDocument, file: NodeId, list: NodeId, rows: VirtualList, ev: &mut Event) {
	let Some(key) = ev.key else { return };
	if ev.mods.primary || ev.mods.secondary || ev.mods.alt {
		return;
	}
	if key == Key::Escape {
		FileHandle::from_root(file).with_view(ui, |ui, view| view.dismiss_contents(ui));
	} else {
		let Some(state) = ui.state_mut::<List>(list) else {
			return;
		};
		let Some(last) = state.entries.len().checked_sub(1) else {
			return;
		};
		let next = match key {
			Key::Up => state.cursor.saturating_sub(1),
			Key::Down => (state.cursor + 1).min(last),
			Key::Home => 0,
			Key::End => last,
			Key::Enter | Key::Space => {
				let index = state.cursor;
				jump(ui, file, index);
				ev.prevent();
				ev.stop();
				return;
			},
			_ => return,
		};
		let old = state.cursor;
		state.cursor = next;
		mark_at(ui, list, rows, old);
		mark_at(ui, list, rows, next);
		set_cursor(ui, list, rows, Some(next));
	}
	ev.prevent();
	ev.stop();
}

fn jump(ui: &mut UiDocument, file: NodeId, index: usize) {
	FileHandle::from_root(file).with(ui, |ui, view, doc| {
		let (Some(doc), Some(pane)) = (doc, &view.contents) else {
			return;
		};
		if pane.version != Some(doc.version) {
			return;
		}
		let Some(offset) = ui
			.state::<List>(pane.list)
			.and_then(|list| list.entries.get(index))
			.map(|entry| entry.heading.offset)
		else {
			return;
		};
		match view.mode {
			Mode::Rendered => {
				if let Some(md) = view.views.markdown {
					md.with_view(ui, |ui, md| md.goto(ui, doc, offset));
				}
			},
			Mode::Source => {
				if let Some(code) = view.views.code {
					code.with_view(ui, |ui, code| code.goto_byte(ui, doc, offset));
				}
			},
			_ => return,
		}
		if !view.touch.on {
			view.focus(ui);
		}
	});
}

impl FileView {
	/// Keeps the toolbar toggle scoped to Markdown text views.
	pub(super) fn sync_contents_button(&mut self, ui: &mut UiDocument) {
		let enabled =
			self.kind == Kind::Markdown && matches!(self.mode, Mode::Rendered | Mode::Source);
		if !enabled {
			self.close_contents(ui);
			if let Some(node) = self.head.contents {
				ui.set_attr(node, "hidden", true);
			}
			return;
		}
		let node = *self.head.contents.get_or_insert_with(|| {
			let button = IconButton::default()
				.icon(Icon::ListTree)
				.label(tr!("file_contents.title"))
				.mount_in(ui, self.head.actions);
			ui.add_class(button, "ed-contents-toggle");
			ui.set_attr(button, "aria-expanded", "false");
			let file = self.root;
			ui.on(button, EventKind::PointerDown, |_, ev| {
				ev.keep_focus();
				ev.stop();
			});
			ui.on(button, EventKind::Click, move |ui, _| {
				FileHandle::from_root(file).with_view(ui, |ui, view| {
					if view.contents.is_some() {
						view.dismiss_contents(ui);
					} else {
						let row_height = if view.touch.on { 44.0 } else { ROW };
						view.contents = Some(Pane::mount(ui, view.frame.body, file, row_height));
						ui.add_class(view.frame.body, "contents-open");
						ui.set_attr(button, "aria-expanded", "true");
					}
				});
			});
			button
		});
		ui.set_attr(node, "hidden", false);
	}

	/// Whether the keyboard is in the outline's list.
	pub(super) fn contents_focused(&self, ui: &UiDocument) -> bool {
		self
			.contents
			.as_ref()
			.is_some_and(|pane| ui.focused() == Some(pane.list))
	}

	/// Closes the outline, handing the keyboard back to the text if the list
	/// had it.
	fn dismiss_contents(&mut self, ui: &mut UiDocument) {
		let focused = self.contents_focused(ui);
		self.close_contents(ui);
		if focused {
			self.focus(ui);
		}
	}

	/// Dismisses the outline and drops its pending snapshot when switching
	/// files.
	pub(super) fn close_contents(&mut self, ui: &mut UiDocument) {
		if let Some(pane) = self.contents.take() {
			ui.remove(pane.root);
			ui.remove_class(self.frame.body, "contents-open");
			if let Some(button) = self.head.contents {
				ui.set_attr(button, "aria-expanded", "false");
			}
		}
	}
}
