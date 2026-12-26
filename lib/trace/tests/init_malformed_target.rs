//! This integration test uses its own process because init installs a global
//! subscriber once.

#![cfg(native)]

use stencil_trace::{Config, init};

#[test]
fn init_accepts_a_literal_target_twice() {
	let prefix = format!("STENCIL_TRACE_TEST_MALFORMED_{}", std::process::id());
	assert!(std::env::var_os(format!("{prefix}_LOG")).is_none());
	let config = Config::new("App", "app")
		.with_targets(&["app=debug"])
		.with_env_prefix(&prefix)
		.without_file()
		.without_stderr();
	init(config);
	init(config);
}
