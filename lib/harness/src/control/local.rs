//! Unix control socket paths are writable only by trusted users.

use std::{
	fs, io,
	os::unix::{
		fs::{MetadataExt, PermissionsExt},
		net::UnixStream,
	},
	path::{Path, PathBuf},
};

use stencil_os::{fs::private_dirs, user};

pub(super) fn default_dir() -> Option<PathBuf> {
	let env = user::Env::current();
	env.runtime_dir("stencil-control")
		.or_else(|| env.home().map(|home| home.join(".stencil-control")))
}

/// Canonicalizes the parent once, then checks the physical path from the root
/// down so another user cannot replace a validated component before bind or
/// chmod.
pub(super) fn checked_path(path: &Path) -> io::Result<PathBuf> {
	let name = path.file_name().ok_or(io::ErrorKind::InvalidInput)?;
	let parent = path
		.parent()
		.filter(|path| !path.is_empty())
		.unwrap_or_else(|| Path::new("."));
	let resolved = fs::canonicalize(parent)?;
	let mut dir = PathBuf::new();
	let uid = user::uid();
	for component in resolved.components() {
		dir.push(component);
		let meta = fs::symlink_metadata(&dir)?;
		let mode = meta.mode();
		if !meta.is_dir()
			|| (meta.uid() != uid && meta.uid() != 0)
			|| (mode & 0o022 != 0 && mode & 0o1000 == 0)
		{
			return Err(io::Error::new(
				io::ErrorKind::PermissionDenied,
				format!("unsafe control directory: {}", dir.display()),
			));
		}
	}
	Ok(dir.join(name))
}

pub(super) fn prepare_default(path: &Path) -> io::Result<PathBuf> {
	let dir = checked_path(path.parent().expect("a default socket has a directory"))?;
	match private_dirs().create(&dir) {
		Ok(()) => {},
		Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {},
		Err(err) => return Err(err),
	}
	let meta = fs::symlink_metadata(&dir)?;
	check_owner(&meta)?;
	if !meta.is_dir() || meta.mode() & 0o777 != 0o700 {
		return Err(io::Error::new(
			io::ErrorKind::PermissionDenied,
			format!("control directory must have mode 0700: {}", dir.display()),
		));
	}
	Ok(dir.join(path.file_name().expect("a default socket has a name")))
}

pub(super) fn check_owner(meta: &fs::Metadata) -> io::Result<()> {
	if meta.uid() != user::uid() {
		return Err(io::Error::from(io::ErrorKind::PermissionDenied));
	}
	Ok(())
}

pub(super) fn restrict(path: &Path) -> io::Result<()> {
	fs::set_permissions(path, fs::Permissions::from_mode(0o600))
}

pub(super) fn check_peer(stream: &UnixStream) -> io::Result<()> {
	if user::peer_uid(stream)? != user::uid() {
		return Err(io::Error::from(io::ErrorKind::PermissionDenied));
	}
	Ok(())
}

#[cfg(test)]
pub(super) fn private_test_dir() -> tempfile::TempDir {
	tempfile::Builder::new()
		.permissions(fs::Permissions::from_mode(0o700))
		.tempdir_in("/tmp")
		.unwrap()
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn default_does_not_follow_a_symlink_or_use_a_shared_directory() {
		let dir = private_test_dir();
		let runtime = dir.path().join("control");
		let socket = runtime.join("a.sock");
		std::os::unix::fs::symlink(dir.path(), &runtime).unwrap();
		assert_eq!(prepare_default(&socket).unwrap_err().kind(), io::ErrorKind::PermissionDenied);
		fs::remove_file(&runtime).unwrap();
		fs::create_dir(&runtime).unwrap();
		fs::set_permissions(&runtime, fs::Permissions::from_mode(0o770)).unwrap();
		assert_eq!(prepare_default(&socket).unwrap_err().kind(), io::ErrorKind::PermissionDenied);
		assert_eq!(checked_path(&socket).unwrap_err().kind(), io::ErrorKind::PermissionDenied);
	}
}
