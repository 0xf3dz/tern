//! A chat's Markdown links of the schemes the user added
//! (`Settings::extra_url_schemes`), from the setting to the system.

use serde_json::json;

use super::*;

/// The addresses the window asked the system to open.
fn opened(app: &Tern) -> Vec<String> {
	app.system.json()["log"]
		.as_array()
		.expect("a log")
		.iter()
		.filter(|entry| entry["op"] == "open-url")
		.filter_map(|entry| Some(entry["url"].as_str()?.to_owned()))
		.collect()
}

/// Adding a scheme makes the links already on screen clickable, and a click
/// hands the desktop the address as written.
#[test]
fn an_added_schemes_link_in_a_chat_opens_in_the_desktops_app() {
	const LINK: &str = ".sf-md a[href^='magnet:']";
	const MAGNET: &str = concat!(
		"magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567&dn=Linux%20ISO",
		"&tr=https%3A%2F%2Fa.example%2Fannounce&tr=https%3A%2F%2Fb.example%2Fannounce",
	);
	let settings = Settings { shell: String::from("/bin/sh"), ..Settings::default() };
	let mut app = Tern::new(Session::new(settings, std::env::temp_dir(), true));
	app.session.set_wake(stencil_thread::Wake::Noop);
	app.ui.set_viewport(1280.0, 800.0, 1.0);
	let pane = app.session.focus_id().unwrap();
	let frame = json!({"sf": "s1", "s": 1, "ops": [
		["add", "main", "s1", null, {"id": "main", "k": "col", "c": [
			{"id": "say", "k": "md", "p": {"text": format!("[Download Linux ISO]({MAGNET})")}},
		]}],
	]});
	let open = json!({"id": "s1", "mode": "inline"});
	app.stage.reclaim_terms(&mut app.session);
	let term = app.session.pane_mut(pane).unwrap().term.as_mut().unwrap();
	term
		.screen_mut()
		.feed(format!("\x1b_tsp;o;{open}\x1b\\\x1b_tsp;f;{frame}\x1b\\").as_bytes());
	app.render();
	frame_at(&mut app, 16.0);
	assert_eq!(app.ui.query_all(".sf-md").unwrap().len(), 1, "the chat is drawn");
	assert!(app.ui.query_all(LINK).unwrap().is_empty(), "its label is plain text by default");

	app.session.settings.extra_url_schemes = vec![String::from("magnet")];
	app.render();
	frame_at(&mut app, 32.0);
	let link = *app.ui.query_all(LINK).unwrap().first().expect("a link");
	let c = app.ui.rect_now(link).raw().center();
	let (button, pointer) = (PointerButton::Primary, Pointer::MOUSE);
	let mods = Modifiers { primary: true, ..Modifiers::default() };
	for event in [
		InputEvent::PointerMove { x: c.x, y: c.y, pointer, mods },
		InputEvent::PointerDown { x: c.x, y: c.y, button, clicks: 1, pointer, mods },
		InputEvent::PointerUp { x: c.x, y: c.y, button, pointer, mods },
	] {
		app.stage.lend_terms(&mut app.session);
		app.ui.handle_input(event);
		deliver(&mut app);
		app.stage.reclaim_terms(&mut app.session);
	}
	frame_at(&mut app, 48.0);
	deliver(&mut app);
	assert_eq!(opened(&app), [MAGNET]);
}
